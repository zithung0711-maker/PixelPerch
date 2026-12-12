//! Liquid Glass popup anchored beside the left edge of the top Dynamic Island
//! notch, opened by the left-edge Tray (`‹`) and Taskbar apps buttons in the
//! notch's tab bar.

use std::cell::{Cell, RefCell};
use std::sync::Once;
use std::time::{Duration, Instant};

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, IDC_ARROW, LoadCursorW, PostMessageW, RegisterClassExW,
    SW_SHOW, SetForegroundWindow, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use super::apps_panel::AppsPanel;
use super::tray_panel::TrayPanel;
use crate::config::Config;
use crate::events::EventSender;
use crate::layout::{RectF, RectI};
use crate::monitors::MonitorInfo;
use crate::render::device::RenderDevice;
use crate::render::island::IslandVisual;
use crate::ui::painter::{TextCache, draw_on};

const CLASS_POPUP: PCWSTR = w!("PixelPerchLeftPopup");

const APPS_POPUP_SIZE: (f32, f32) = (380.0, 176.0);
const TRAY_POPUP_SIZE: (f32, f32) = (310.0, 148.0);
const POPUP_GAP: f32 = 8.0;
const POPUP_PAD: f32 = 12.0;
const REOPEN_GUARD: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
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

#[derive(Default)]
struct EdgeDock {
    cfg: Config,
    dev: Option<RenderDevice>,
    text: TextCache,
    popup: Option<Popup>,
    last_close: Option<(Which, Instant)>,
    apps: AppsPanel,
    tray: TrayPanel,
}

thread_local! {
    static DOCK: RefCell<Option<EdgeDock>> = const { RefCell::new(None) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn with_dock<R>(f: impl FnOnce(&mut Option<EdgeDock>) -> R) -> Option<R> {
    if BUSY.get() {
        return None;
    }
    BUSY.set(true);
    let r = DOCK.with_borrow_mut(f);
    BUSY.set(false);
    Some(r)
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS_POPUP,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

fn enable_backdrop(hwnd: HWND) {
    let on = BOOL(1);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&on as *const BOOL).cast(),
            size_of::<BOOL>() as u32,
        );
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let res = with_dock(|slot| {
        let Some(dock) = slot.as_mut() else { return None };
        if dock.popup.as_ref().is_some_and(|p| p.hwnd == hwnd) {
            return dock.route_popup(msg, wp, lp);
        }
        None
    })
    .flatten();
    res.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

fn popup_rect(notch: RectI, mon: &MonitorInfo, size_dip: (f32, f32)) -> RectI {
    let s = mon.scale;
    let w = (size_dip.0 * s).round() as i32;
    let h = (size_dip.1 * s).round() as i32;
    let gap = (POPUP_GAP * s).round() as i32;
    let margin = (8.0 * s).round() as i32;
    if notch.left - mon.rect.left >= w + gap + margin {
        let left = notch.left - gap - w;
        let top = notch.top.clamp(mon.rect.top + margin, (mon.rect.bottom - h - margin).max(mon.rect.top + margin));
        RectI { left, top, right: left + w, bottom: top + h }
    } else {
        let left = notch.left.clamp(mon.rect.left + margin, (mon.rect.right - w - margin).max(mon.rect.left + margin));
        let top = (notch.bottom + gap).min((mon.rect.bottom - h - margin).max(mon.rect.top + margin));
        RectI { left, top, right: left + w, bottom: top + h }
    }
}

fn dip_from_lp(lp: LPARAM, scale: f32) -> (f32, f32) {
    let x = (lp.0 & 0xFFFF) as i16 as f32 / scale;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
    (x, y)
}

impl EdgeDock {
    fn open_popup(&mut self, which: Which, notch: RectI, cfg: &Config, dev: &RenderDevice, tx: &EventSender, mon: &MonitorInfo) {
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
        register_class();

        self.cfg = cfg.clone();
        self.dev = Some(dev.clone());

        let size_dip = which.popup_size();
        let r = popup_rect(notch, mon, size_dip);
        let s = mon.scale;
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
        let Ok(instance) = (unsafe { GetModuleHandleW(None) }) else { return };
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(ex, CLASS_POPUP, w!("PixelPerch popup"), WS_POPUP, r.left, r.top, r.width(), r.height(), None, None, Some(instance.into()), None)
        }) else {
            return;
        };
        enable_backdrop(hwnd);
        let Ok(mut visual) = IslandVisual::new(dev, hwnd) else {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        };
        let theme = cfg.active_theme().clone();
        let _ = visual.set_theme(&theme);
        let tsize = Vector2 { x: r.width() as f32, y: r.height() as f32 };
        let _ = visual.set_shape(tsize, Vector2::default(), 14.0 * s, None, 0.0, false);
        let _ = visual.resize_content(dev, tsize.x, tsize.y);

        match which {
            Which::Apps => self.apps.refresh(cfg, dev),
            Which::Tray => self.tray.open(dev, tx),
        }

        self.popup = Some(Popup { hwnd, which, visual, size_dip, scale: s });
        self.draw_popup();
        let origin = Vector2 { x: tsize.x, y: (20.0 * s).min(tsize.y) };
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
        }
    }

    fn draw_popup(&mut self) {
        let Some(p) = &self.popup else { return };
        let Some(dev) = &self.dev else { return };
        let theme = self.cfg.active_theme().clone();
        let area = RectF {
            x: POPUP_PAD,
            y: POPUP_PAD,
            w: (p.size_dip.0 - 2.0 * POPUP_PAD).max(1.0),
            h: (p.size_dip.1 - 2.0 * POPUP_PAD).max(1.0),
        };
        let which = p.which;
        let scale = p.scale;
        let _ = draw_on(p.visual.content_surface(), &dev.dwrite, &self.text, &theme, scale, |painter| match which {
            Which::Apps => self.apps.draw(painter, area),
            Which::Tray => self.tray.draw(painter, area),
        });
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
                let dev = self.dev.clone();
                match which {
                    Which::Apps => {
                        if let Some(d) = dev.as_ref() {
                            let (redraw, close) = self.apps.click(x, y, right, &self.cfg, d);
                            if close {
                                self.close_popup();
                            } else if redraw {
                                self.draw_popup();
                            }
                        }
                    }
                    Which::Tray => {
                        if let Some(d) = dev.as_ref()
                            && self.tray.click(x, y, right, d)
                        {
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
    }
}

pub fn toggle(which: Which, notch_rect: RectI, cfg: &Config, dev: &RenderDevice, tx: &EventSender, mon: &MonitorInfo) {
    with_dock(|slot| {
        let dock = slot.get_or_insert_with(EdgeDock::default);
        dock.open_popup(which, notch_rect, cfg, dev, tx, mon);
    });
}

pub fn active() -> Option<Which> {
    with_dock(|slot| slot.as_ref().and_then(|d| d.popup.as_ref().map(|p| p.which))).flatten()
}

pub fn on_tray_changed() {
    with_dock(|slot| {
        let Some(dock) = slot.as_mut() else { return };
        let Some(dev) = dock.dev.clone() else { return };
        if dock.popup.as_ref().is_some_and(|p| p.which == Which::Tray) {
            dock.tray.refresh(&dev);
            dock.draw_popup();
        }
    });
}

pub fn close() {
    with_dock(|slot| {
        if let Some(dock) = slot.as_mut() {
            dock.close_popup();
        }
    });
}

pub fn shutdown() {
    with_dock(|slot| {
        drop(slot.take());
    });
}
