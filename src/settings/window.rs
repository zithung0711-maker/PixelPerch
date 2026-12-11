//! The Settings window: a normal app window with Windows 11 acrylic glass,
//! a sidebar of pages with coloured icons, and rows of switches, choices
//! and sliders grouped into glass cards. Every change is
//! written straight into config.toml, which the island already watches, so
//! it applies live.

use std::cell::Cell;
use std::ops::Range;

use windows::Foundation::Numerics::Vector2;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionDrawingSurface, CompositionStretch, SpriteVisual};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, KillTimer, SetTimer, WM_TIMER, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
    GetSystemMetrics, GetWindowLongPtrW, HICON, IDC_ARROW, IMAGE_ICON, IsIconic, LR_DEFAULTCOLOR, LoadCursorW, LoadIconW, LoadImageW, MINMAXINFO,
    SM_CXSMICON, SM_CYSMICON, RegisterClassExW, SW_RESTORE, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, WM_ACTIVATE, WM_CAPTURECHANGED,
    WM_CLOSE, WM_DPICHANGED, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY,
    WM_SIZE, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, Result, w};

use super::calendars::{self, CalHit, PROVIDERS};
use super::edit::{toml_array, toml_string};
use crate::calendar::feeds::{self, Check};
use super::model::{Control, Page, Row, cards, chosen_language, languages, pages, slider_toml, slider_value, toggle_panel};
use super::widgets::{self, INSET, Look, Pointer, R_CARD, R_CONTROL, WHITE, faint, lit};
use crate::config::{self, Config, Rgba, Theme};
use crate::i18n::{tr, trf};
use crate::layout::RectF;
use crate::log;
use crate::render::device::RenderDevice;
use crate::update::Status;
use crate::ui::painter::{Align, Painter, TextCache, TextStyle, draw_on};
use crate::ui::touch;

const CLASS: PCWSTR = w!("PixelPerchSettings");
const START_W: f32 = 940.0;
const START_H: f32 = 660.0;
const MIN_W: f32 = 780.0;
const MIN_H: f32 = 520.0;
const SIDEBAR_W: f32 = 236.0;
const PAD: f32 = 32.0;
/// Where the page's title and the line under it sit.
const TITLE_Y: f32 = 26.0;
const SUBTITLE_Y: f32 = 64.0;
/// Where the page's cards start to show (they scroll under the title).
const TOP: f32 = 104.0;
/// Pages get no wider than this, however wide the window.
const CONTENT_MAX_W: f32 = 820.0;
/// Between two cards.
const CARD_GAP: f32 = 18.0;
/// Room left under the last card when scrolled to the end.
const BOTTOM_ROOM: f32 = 28.0;
const WHEEL_STEP: f32 = 60.0;
/// The sidebar's pages: where the first is, how far apart, how tall.
const NAV_TOP: f32 = 82.0;
const NAV_STEP: f32 = 36.0;
const NAV_H: f32 = 32.0;
const TILE: f32 = 24.0;
/// The island preview at the top of Appearance.
const PREVIEW_H: f32 = 122.0;
/// Windows' message when the pointer leaves the window.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Set in a mouse message's wparam while the left button is down.
const MK_LBUTTON: usize = 0x0001;

thread_local! {
    /// The open window, so the tray brings it forward instead of opening a second.
    static OPEN: Cell<isize> = const { Cell::new(0) };
}

#[derive(Clone, Debug)]
enum Hit {
    Nav(usize),
    Toggle(&'static str, &'static str, bool),
    Choice(&'static str, &'static str, &'static str),
    Language(&'static str),
    Slider(usize, RectF),
    Panel(&'static str, bool),
    Theme(String),
    Unmute(String),
    OpenData,
    OpenConfig,
    Project,
    CheckUpdate,
    InstallUpdate,
    Cal(CalHit),
}

/// Looks again while a calendar link is being checked.
const TIMER_CHECK: usize = 1;
const CHECK_MS: u32 = 250;

struct Win {
    hwnd: HWND,
    dev: RenderDevice,
    _target: DesktopWindowTarget,
    content: SpriteVisual,
    surface: CompositionDrawingSurface,
    text: TextCache,
    view: View,
    hits: Vec<(RectF, Hit)>,
    /// A finger down: where, its last height, and whether it has dragged.
    finger: Option<((f32, f32), f32, bool)>,
    /// Windows will say when the mouse leaves.
    tracking: bool,
    scale: f32,
}

/// What the window shows, and everything needed to draw it.
struct View {
    pages: Vec<Page>,
    page: usize,
    cfg: Config,
    scroll: f32,
    /// Slider being dragged: (row index, track, value shown).
    drag: Option<(usize, RectF, f32)>,
    /// Whose steps "Your calendars" shows.
    provider: usize,
    /// The mouse, for what lights up under it.
    ptr: Pointer,
    /// The client area in DIPs.
    size: (f32, f32),
}

/// Opens the Settings window, or brings it forward if it is already open.
pub fn open(dev: &RenderDevice) {
    let open = OPEN.with(|o| o.get());
    if open != 0 {
        let h = HWND(open as *mut _);
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            raise(h);
        }
        return;
    }
    if let Err(e) = create(dev) {
        log::debug(&format!("settings window failed: {e}"));
    }
}

/// Something it shows has changed elsewhere.
pub fn refresh() {
    if let Some(w) = state(HWND(OPEN.get() as *mut _)) {
        w.redraw();
    }
}

/// The settings themselves mean something else now.
pub fn reread() {
    if let Some(w) = state(HWND(OPEN.get() as *mut _)) {
        w.view.cfg = read_config();
        w.retitle();
        w.redraw();
    }
}

fn create(dev: &RenderDevice) -> Result<()> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // The app icon (resource 1) on the title bar and taskbar button.
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
            hIconSm: LoadImageW(Some(instance.into()), PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR)
                .map(|h| HICON(h.0))
                .unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            CLASS,
            &HSTRING::from(tr("PixelPerch Settings")),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            START_W as i32,
            START_H as i32,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let _ = SetWindowPos(hwnd, None, 0, 0, (START_W * scale) as i32, (START_H * scale) as i32, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE);
        glass(hwnd);
        let win = Win::new(hwnd, dev.clone(), scale)?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(win)) as isize);
        OPEN.with(|o| o.set(hwnd.0 as isize));
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        raise(hwnd);
        if let Some(w) = state(hwnd) {
            w.layout();
        }
    }
    Ok(())
}

/// Brings the window to the front. Windows may refuse focus to a process
/// the user isn't using, so it is also lifted in the z-order directly.
pub fn raise(h: HWND) {
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(h);
    }
}

/// Dark title bar and acrylic glass behind the whole window.
pub fn glass(hwnd: HWND) {
    unsafe {
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const BOOL).cast(), size_of::<BOOL>() as u32);
        let kind = DWMSBT_TRANSIENTWINDOW;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as *const std::ffi::c_void, size_of_val(&kind) as u32);
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
    }
}

fn state(hwnd: HWND) -> Option<&'static mut Win> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Win;
    // SAFETY: set from Box::into_raw in `create`, cleared in WM_NCDESTROY; only
    // this window's procedure (one UI thread) touches it.
    unsafe { p.as_mut() }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        let p = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut Win;
        if !p.is_null() {
            let win = unsafe { Box::from_raw(p) };
            let dev = win.dev.clone();
            drop(win);
            dev.trim_idle();
        }
        OPEN.with(|o| o.set(0));
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_GETMINMAXINFO {
        let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
        let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
        info.ptMinTrackSize.x = (MIN_W * scale) as i32;
        info.ptMinTrackSize.y = (MIN_H * scale) as i32;
        return LRESULT(0);
    }
    match state(hwnd) {
        Some(w) => w.handle(msg, wparam, lparam).unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }),
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl Win {
    fn new(hwnd: HWND, dev: RenderDevice, scale: f32) -> Result<Win> {
        let c = &dev.compositor;
        let interop: ICompositorDesktopInterop = c.cast()?;
        let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, false)? };
        let root = c.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(Vector2 { x: 1.0, y: 1.0 })?;
        target.SetRoot(&root)?;
        let content = c.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&content)?;
        let surface = dev.create_surface(1.0, 1.0)?;
        Ok(Win {
            hwnd,
            dev,
            _target: target,
            content,
            surface,
            text: TextCache::default(),
            view: View { pages: pages(), page: 0, cfg: read_config(), scroll: 0.0, drag: None, provider: 0, ptr: Pointer::default(), size: (0.0, 0.0) },
            hits: Vec::new(),
            finger: None,
            tracking: false,
            scale,
        })
    }

    fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_SIZE => self.layout(),
            WM_DPICHANGED => {
                self.scale = (wparam.0 & 0xFFFF) as f32 / 96.0;
                let r = unsafe { &*(lparam.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                self.layout();
            }
            WM_ACTIVATE => {
                // Pick up edits made in the file or the island meanwhile.
                self.view.cfg = read_config();
                self.redraw();
                return None;
            }
            WM_LBUTTONDOWN => {
                let at = self.dip(lparam);
                // A finger lost on the way never lifted: start afresh.
                self.finger = None;
                self.view.ptr = Pointer { at: Some(at), down: true };
                // A finger may be scrolling: its tap counts when it lifts.
                if touch::from_finger() && !matches!(self.hit_at(at), Some(Hit::Slider(..))) {
                    self.finger = Some((at, at.1, false));
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                    self.redraw();
                } else {
                    self.on_down(at);
                }
            }
            WM_MOUSEMOVE if self.finger.is_some() => {
                let (x, y) = self.dip(lparam);
                if let Some(((sx, sy), last, moved)) = self.finger.as_mut() {
                    *moved = *moved || touch::is_drag(x - *sx, y - *sy);
                    if *moved {
                        // The page follows the finger, and nothing stays pressed.
                        self.view.scroll -= y - *last;
                        *last = y;
                        self.view.ptr = Pointer::default();
                        self.redraw();
                    }
                }
            }
            WM_LBUTTONUP if self.finger.is_some() => {
                // Taken first: letting go of the mouse sends WM_CAPTURECHANGED
                // straight away, and that clears it.
                let finger = self.finger.take();
                unsafe {
                    let _ = ReleaseCapture();
                }
                self.view.ptr = Pointer::default();
                match finger {
                    Some((at, _, false)) => self.on_down(at),
                    _ => self.redraw(),
                }
            }
            // Taken away (Alt+Tab, a dialog): no button-up follows.
            WM_CAPTURECHANGED => {
                self.finger = None;
                if self.view.drag.is_some() {
                    self.on_drag_end();
                }
            }
            WM_MOUSEMOVE if self.view.drag.is_some() => self.on_drag(self.dip(lparam).0),
            WM_LBUTTONUP if self.view.drag.is_some() => self.on_drag_end(),
            WM_MOUSEMOVE => self.on_hover(self.dip(lparam), wparam.0 & MK_LBUTTON != 0),
            WM_LBUTTONUP => {
                if self.view.ptr.down {
                    self.view.ptr.down = false;
                    self.redraw();
                }
            }
            WM_MOUSELEAVE => self.on_leave(),
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
                self.view.scroll -= delta / 120.0 * WHEEL_STEP;
                self.redraw();
            }
            WM_TIMER if wparam.0 == TIMER_CHECK => {
                if feeds::check() != Check::Checking {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_CHECK);
                    }
                }
                self.redraw();
            }
            WM_CLOSE => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn dip(&self, lparam: LPARAM) -> (f32, f32) {
        let x = (lparam.0 & 0xFFFF) as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        (x / self.scale, y / self.scale)
    }

    /// The mouse moved: redraws only when it is over something else now.
    fn on_hover(&mut self, at: (f32, f32), down: bool) {
        if touch::from_finger() {
            return;
        }
        self.track_leave();
        let was = (under(&self.hits, self.view.ptr.at), self.view.ptr.down);
        self.view.ptr = Pointer { at: Some(at), down };
        if (under(&self.hits, self.view.ptr.at), down) != was {
            self.redraw();
        }
    }

    fn on_leave(&mut self) {
        self.tracking = false;
        let was = under(&self.hits, self.view.ptr.at);
        self.view.ptr = Pointer::default();
        if was.is_some() {
            self.redraw();
        }
    }

    /// Asks Windows for WM_MOUSELEAVE, once each time the mouse comes in.
    fn track_leave(&mut self) {
        if self.tracking {
            return;
        }
        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
        self.tracking = unsafe { TrackMouseEvent(&mut t).is_ok() };
    }

    /// Matches the drawing surface to the client area and redraws.
    fn layout(&mut self) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        let (pw, ph) = ((r.right - r.left).max(1) as f32, (r.bottom - r.top).max(1) as f32);
        if (pw, ph) != (self.view.size.0 * self.scale, self.view.size.1 * self.scale) || self.view.size.0 == 0.0 {
            if let Err(e) = self.resize(pw, ph) {
                log::debug(&format!("settings resize failed: {e}"));
                return;
            }
            self.view.size = (pw / self.scale, ph / self.scale);
        }
        self.redraw();
    }

    fn resize(&mut self, pw: f32, ph: f32) -> Result<()> {
        self.surface = self.dev.create_surface(pw, ph)?;
        let brush = self.dev.compositor.CreateSurfaceBrushWithSurface(&self.surface)?;
        brush.SetStretch(CompositionStretch::None)?;
        brush.SetHorizontalAlignmentRatio(0.0)?;
        brush.SetVerticalAlignmentRatio(0.0)?;
        self.content.SetBrush(&brush)?;
        self.content.SetSize(Vector2 { x: pw, y: ph })
    }

    fn redraw(&mut self) {
        let accent = self.view.cfg.active_theme().accent;
        let theme = Theme { text: WHITE, subtext: faint(0x9E), accent: Rgba(accent.0, accent.1, accent.2, 0xFF), ..Theme::default() };
        let mut hits = Vec::new();
        let surface = self.surface.clone();
        let dwrite = self.dev.dwrite.clone();
        self.view.clamp_scroll();
        let blur = crate::render::transparency_enabled();
        let view = &self.view;
        let res = draw_on(&surface, &dwrite, &self.text, &theme, self.scale, |p| view.draw(p, !blur, &mut hits));
        if let Err(e) = res {
            log::debug(&format!("settings draw failed: {e}"));
        }
        self.hits = hits;
    }

    /// What is under (`x`, `y`): the topmost hit.
    fn hit_at(&self, (x, y): (f32, f32)) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h).map(|(_, h)| h.clone())
    }

    fn on_down(&mut self, (x, y): (f32, f32)) {
        let Some(hit) = self.hit_at((x, y)) else {
            return;
        };
        match hit {
            Hit::Nav(i) => {
                self.view.page = i;
                self.view.scroll = 0.0;
            }
            Hit::Toggle(t, k, on) => self.write(t, k, &on.to_string()),
            Hit::Choice(t, k, v) => self.write(t, k, &toml_string(v)),
            Hit::Panel(name, on) => {
                let list = toggle_panel(&self.view.cfg.panels, name, on);
                if list.is_empty() {
                    // At least one tab stays.
                    self.redraw();
                    return;
                }
                self.write_all("", &[("panels", &toml_array(&list)), ("panels_version", &config::PANELS_VERSION.to_string())]);
            }
            Hit::Theme(name) => self.write("", "theme", &toml_string(&name)),
            Hit::Language(code) => self.write("general", "language", &toml_string(code)),
            Hit::Unmute(app) => {
                let list: Vec<String> = self.view.cfg.notifications.muted_apps.iter().filter(|a| **a != app).cloned().collect();
                self.write("notifications", "muted_apps", &toml_array(&list));
            }
            Hit::OpenData => shell_open(&config::data_dir().to_string_lossy()),
            Hit::OpenConfig => shell_open(&config::config_path().to_string_lossy()),
            Hit::Project => shell_open(crate::update::PAGE),
            Hit::CheckUpdate => crate::update::check_now(),
            Hit::InstallUpdate => crate::update::ask_install(),
            Hit::Slider(i, track) => {
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.view.drag = Some((i, track, 0.0));
                self.on_drag(x);
                return;
            }
            Hit::Cal(h) => self.on_calendar(h),
        }
        self.redraw();
    }

    fn on_calendar(&mut self, h: CalHit) {
        match h {
            CalHit::Provider(i) => self.view.provider = i,
            CalHit::Open(i) => shell_open(PROVIDERS[i.min(PROVIDERS.len() - 1)].page),
            CalHit::Paste => {
                // Only on a press: the clipboard is read once and not kept.
                let text = crate::clipboard::watch::read_text(self.hwnd).unwrap_or_default();
                feeds::add(&text);
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_CHECK, CHECK_MS, None);
                }
            }
            CalHit::Remove(i) => feeds::remove(i),
        }
    }

    fn on_drag(&mut self, x: f32) {
        let Some((i, track, _)) = self.view.drag else { return };
        let Some((_, _, min, max, step)) = self.view.slider_of(i) else { return };
        let v = slider_value((x - track.x) / track.w, min, max, step);
        self.view.drag = Some((i, track, v));
        self.redraw();
    }

    fn on_drag_end(&mut self) {
        // Taken before letting go, which runs WM_CAPTURECHANGED at once.
        let drag = self.view.drag.take();
        unsafe {
            let _ = ReleaseCapture();
        }
        // A finger leaves nothing under it to light up.
        self.view.ptr = if touch::from_finger() { Pointer::default() } else { Pointer { down: false, ..self.view.ptr } };
        let Some((i, _, v)) = drag else { return };
        if let Some((t, k, _, _, step)) = self.view.slider_of(i) {
            self.write(t, k, &slider_toml(v, step));
        }
        self.redraw();
    }

    /// Sets one key in config.toml (the island reloads it by itself).
    fn write(&mut self, table: &str, key: &str, value: &str) {
        self.write_all(table, &[(key, value)]);
    }

    /// The title bar, in the current language.
    fn retitle(&self) {
        unsafe {
            let _ = SetWindowTextW(self.hwnd, &HSTRING::from(tr("PixelPerch Settings")));
        }
    }

    fn write_all(&mut self, table: &str, keys: &[(&str, &str)]) {
        match super::edit::save_keys(table, keys) {
            Ok(c) => {
                // The words change at once; the island follows when it reads the file.
                if crate::i18n::apply(&c.general.language) {
                    self.retitle();
                }
                self.view.cfg = c;
            }
            Err(e) => log::debug(&format!("settings: {e}")),
        }
    }
}

impl View {
    /// The whole window; `backdrop` when Windows paints no glass behind it.
    fn draw(&self, p: &mut Painter, backdrop: bool, hits: &mut Vec<(RectF, Hit)>) {
        let (w, h) = self.size;
        if backdrop {
            aurora(p, w, h);
        }
        self.draw_sidebar(p, h, hits);
        self.draw_page(p, RectF { x: SIDEBAR_W, y: 0.0, w: w - SIDEBAR_W, h }, hits);
    }

    fn draw_sidebar(&self, p: &mut Painter, h: f32, hits: &mut Vec<(RectF, Hit)>) {
        p.round_rect(RectF { x: 0.0, y: 0.0, w: SIDEBAR_W, h }, 0.0, faint(0x06));
        p.round_rect(RectF { x: SIDEBAR_W - 1.0, y: 0.0, w: 1.0, h }, 0.0, faint(0x0E));
        draw_brand(p);
        for (i, page) in self.pages.iter().enumerate() {
            let r = RectF { x: 12.0, y: NAV_TOP + i as f32 * NAV_STEP, w: SIDEBAR_W - 24.0, h: NAV_H };
            self.draw_nav(p, r, page, i == self.page);
            hits.push((r, Hit::Nav(i)));
        }
    }

    /// One page in the sidebar: its icon tile and name, on a glass pill when chosen.
    fn draw_nav(&self, p: &mut Painter, r: RectF, page: &Page, on: bool) {
        let look = self.ptr.look(r);
        if on {
            p.round_rect(r, R_CONTROL, lit(0x1A, look));
            p.sheen(r, R_CONTROL, WHITE, 0x0C);
            p.round_rect_stroke(r, R_CONTROL, 1.0, faint(0x16));
        } else if look != Look::Idle {
            p.round_rect(r, R_CONTROL, lit(0x00, look));
        }
        widgets::tile(p, RectF { x: r.x + 5.0, y: r.y + (r.h - TILE) / 2.0, w: TILE, h: TILE }, page.colour, page.glyph);
        let st = TextStyle { size: 13.0, weight: if on { 600 } else { 400 }, color: if on { WHITE } else { faint(0xD0) }, ..TextStyle::default() };
        p.text(tr(page.title), RectF { x: r.x + 40.0, w: r.w - 46.0, ..r }, &st);
    }

    fn row_height(&self, r: &Row) -> f32 {
        row_height(r, self.content_w(), self.cfg.themes.len())
    }

    /// How wide the page's cards are.
    fn content_w(&self) -> f32 {
        (self.size.0 - SIDEBAR_W - 2.0 * PAD).min(CONTENT_MAX_W)
    }

    /// The preview's height and the gap under it, on the page that has one
    /// (the one with the themes).
    fn preview_room(page: &Page) -> f32 {
        if page.rows.iter().any(|r| matches!(r.control, Control::Themes)) { PREVIEW_H + CARD_GAP } else { 0.0 }
    }

    /// How tall each row of the page is.
    fn row_heights(&self) -> Vec<f32> {
        self.pages[self.page].rows.iter().map(|r| self.row_height(r)).collect()
    }

    /// Keeps the page's scroll within its content.
    fn clamp_scroll(&mut self) {
        let page = &self.pages[self.page];
        let (_, rows) = stack(&self.row_heights(), &cards(&page.rows));
        let total = Self::preview_room(page) + rows;
        let view_h = self.size.1 - TOP;
        self.scroll = self.scroll.clamp(0.0, (total - view_h + BOTTOM_ROOM).max(0.0));
    }

    fn draw_page(&self, p: &mut Painter, area: RectF, hits: &mut Vec<(RectF, Hit)>) {
        let page = &self.pages[self.page];
        let (x, w) = (area.x + PAD, self.content_w());
        draw_head(p, page, x, w);
        let view = RectF { x: area.x, y: TOP, w: area.w, h: area.h - TOP };
        if self.scroll > 0.0 {
            // A fine line where the cards slide under the title.
            widgets::hairline(p, area.x, TOP - 1.0, area.w);
        }
        p.push_clip(view);
        let mut y = TOP - self.scroll;
        if Self::preview_room(page) > 0.0 {
            self.draw_preview(p, RectF { x, y, w, h: PREVIEW_H });
            y += Self::preview_room(page);
        }
        let heights = self.row_heights();
        let groups = cards(&page.rows);
        let (ys, _) = stack(&heights, &groups);
        let shows = |r: RectF| r.y + r.h > view.y && r.y < view.y + view.h;
        for g in groups {
            let last = g.end - 1;
            let c = RectF { x, y: y + ys[g.start], w, h: ys[last] + heights[last] - ys[g.start] };
            if !shows(c) {
                continue;
            }
            widgets::card(p, c);
            for i in g.clone() {
                let r = RectF { x, y: y + ys[i], w, h: heights[i] };
                if i > g.start {
                    widgets::hairline(p, x + INSET, r.y, w - 2.0 * INSET);
                }
                if shows(r) {
                    self.draw_row(p, r, i, &page.rows[i], hits);
                }
            }
        }
        p.pop_clip();
        hits.retain(|(r, h)| matches!(h, Hit::Nav(_)) || shows(*r));
    }

    /// The island as it will look: closed and open, in the current theme.
    fn draw_preview(&self, p: &mut Painter, r: RectF) {
        widgets::card(p, r);
        let theme = self.cfg.active_theme();
        let isl = &self.cfg.island;
        let fill = Rgba(theme.tint.0, theme.tint.1, theme.tint.2, theme.tint.3.max(0xC0));
        let cw = isl.collapsed_w.min(r.w / 2.0 - 40.0);
        let closed = RectF { x: r.x + r.w * 0.25 - cw / 2.0, y: r.y + r.h / 2.0 - isl.collapsed_h / 2.0, w: cw, h: isl.collapsed_h };
        p.round_rect(closed, isl.radius_collapsed.min(closed.h / 2.0), fill);
        p.circle(closed.x + closed.w - 18.0, closed.y + closed.h / 2.0, 3.5, theme.accent);
        let k = (r.h - 24.0) / isl.expanded_h;
        let open = RectF { w: isl.expanded_w * k, h: isl.expanded_h * k, x: r.x + r.w * 0.72 - isl.expanded_w * k / 2.0, y: r.y + 12.0 };
        p.round_rect(open, isl.radius_expanded * k, fill);
        let st = TextStyle { size: 11.0, align: Align::Center, ..TextStyle::default() };
        p.text(&format!("{} · {} · {}", tr("Music"), tr("Tasks"), tr("Clipboard")), RectF { y: open.y + 8.0, h: 16.0, ..open }, &TextStyle { color: theme.text, ..st });
        p.progress(RectF { x: open.x + 16.0, y: open.y + open.h - 22.0, w: open.w - 32.0, h: 4.0 }, 0.4, theme.accent);
    }

    /// How wide a row's control is, so its words stop short of it.
    fn control_w(&self, p: &Painter, row: &Row) -> f32 {
        match &row.control {
            Control::Toggle { .. } | Control::Panel(_) => widgets::SWITCH_W,
            Control::Choice { options, .. } => widgets::segments_width(p, &labels(options)),
            Control::Slider { .. } => SLIDER_W + VALUE_W,
            _ => 0.0,
        }
    }

    fn draw_row(&self, p: &mut Painter, r: RectF, i: usize, row: &Row, hits: &mut Vec<(RectF, Hit)>) {
        // A switch's whole row is pressed to flip it, so the whole row lights up.
        let flips = matches!(row.control, Control::Toggle { .. } | Control::Panel(_));
        let look = if flips { self.ptr.look(r) } else { Look::Idle };
        if look != Look::Idle {
            p.round_rect(r.inset(4.0), R_CARD - 4.0, lit(0x00, look));
        }
        self.draw_label(p, r, row);
        let cy = r.y + r.h / 2.0;
        let right = r.x + r.w - INSET;
        match &row.control {
            Control::Toggle { table, key, get } => {
                let on = get(&self.cfg);
                widgets::switch_as(p, right, cy, on, look);
                hits.push((r, Hit::Toggle(table, key, !on)));
            }
            Control::Panel(name) => {
                let on = self.cfg.panels.iter().any(|p| p == name);
                widgets::switch_as(p, right, cy, on, look);
                hits.push((r, Hit::Panel(name, !on)));
            }
            Control::Choice { table, key, options, get } => {
                let names = labels(options);
                let cur = get(&self.cfg);
                let chosen = options.iter().position(|(v, _)| *v == cur);
                let x = right - widgets::segments_width(p, &names);
                let segs = widgets::segments(p, &self.ptr, x, cy, &names, chosen);
                hits.extend(segs.into_iter().zip(options.iter()).map(|(s, (v, _))| (s, Hit::Choice(table, key, v))));
            }
            Control::Slider { .. } => self.draw_slider(p, right, cy, i, row, hits),
            Control::Themes => self.draw_themes(p, r, hits),
            Control::Muted => self.draw_muted(p, r, hits),
            Control::DataFolder => draw_data(p, &self.ptr, r, hits),
            Control::Updates => draw_updates(p, &self.ptr, r, &crate::update::status(), hits),
            Control::Language => self.draw_languages(p, r, hits),
            Control::Calendars => {
                let mut cal = Vec::new();
                calendars::draw(p, &self.ptr, r, self.provider, &mut cal);
                hits.extend(cal.into_iter().map(|(r, h)| (r, Hit::Cal(h))));
            }
        }
    }

    /// The row's name, and what it does under it; a block's sit at its top.
    fn draw_label(&self, p: &mut Painter, r: RectF, row: &Row) {
        let room = self.control_w(p, row);
        let w = r.w - 2.0 * INSET - if room > 0.0 { room + 16.0 } else { 0.0 };
        let has_desc = !row.desc.is_empty();
        let top = if row.control.is_block() || has_desc { r.y + 12.0 } else { r.y + (r.h - 20.0) / 2.0 };
        let label = TextStyle { size: 13.5, weight: 600, color: WHITE, ..TextStyle::default() };
        p.text(tr(row.label), RectF { x: r.x + INSET, y: top, w, h: 20.0 }, &label);
        if has_desc {
            let d = TextStyle { size: 11.5, color: faint(0x96), ..TextStyle::default() };
            p.text(tr(row.desc), RectF { x: r.x + INSET, y: top + 21.0, w, h: 18.0 }, &d);
        }
    }

    fn draw_slider(&self, p: &mut Painter, right: f32, cy: f32, i: usize, row: &Row, hits: &mut Vec<(RectF, Hit)>) {
        let Control::Slider { min, max, step, unit, get, .. } = &row.control else { return };
        let dragged = matches!(self.drag, Some((di, _, _)) if di == i);
        let v = match self.drag {
            Some((di, _, dv)) if di == i => dv,
            _ => get(&self.cfg),
        };
        let track = RectF { x: right - SLIDER_W, y: cy - 10.0, w: SLIDER_W, h: 20.0 };
        let hit = RectF { x: track.x - 10.0, y: cy - 14.0, w: track.w + 20.0, h: 28.0 };
        let look = if dragged { Look::Pressed } else { self.ptr.look(hit) };
        widgets::slider(p, track, (v - min) / (max - min), look);
        let st = TextStyle { size: 12.0, color: faint(0xC8), align: Align::Right, mono: true, ..TextStyle::default() };
        p.text(&format!("{}{unit}", slider_toml(v, *step)), RectF { x: track.x - VALUE_W, y: cy - 9.0, w: VALUE_W - 16.0, h: 18.0 }, &st);
        hits.push((hit, Hit::Slider(i, track)));
    }

    fn draw_themes(&self, p: &mut Painter, r: RectF, hits: &mut Vec<(RectF, Hit)>) {
        let in_row = themes_in_row(r.w);
        for (i, name) in self.cfg.theme_names().into_iter().enumerate() {
            let Some(t) = self.cfg.themes.get(name) else { continue };
            let x = r.x + INSET + (i % in_row) as f32 * (SWATCH_W + SWATCH_GAP);
            let card = RectF { x, y: r.y + 60.0 + (i / in_row) as f32 * SWATCH_STEP, w: SWATCH_W, h: 62.0 };
            let look = self.ptr.look(card);
            let ring = RectF { x: card.x - 3.5, y: card.y - 3.5, w: card.w + 7.0, h: card.h + 7.0 };
            if *name == self.cfg.theme {
                p.round_rect_stroke(ring, R_CARD + 2.0, 2.0, p.theme.accent);
            } else if look != Look::Idle {
                p.round_rect_stroke(ring, R_CARD + 2.0, 1.5, lit(0x40, look));
            }
            let fill = Rgba(t.tint.0, t.tint.1, t.tint.2, t.tint.3.max(0xD0));
            p.round_rect(card, R_CARD - 1.0, fill);
            p.sheen(card, R_CARD - 1.0, WHITE, 0x14);
            p.round_rect_stroke(card, R_CARD - 1.0, 1.0, faint(0x18));
            p.round_rect(RectF { x: card.x + 14.0, y: card.y + 14.0, w: 44.0, h: 10.0 }, 5.0, Rgba(t.text.0, t.text.1, t.text.2, 0xE0));
            p.circle(card.x + card.w - 18.0, card.y + 19.0, 5.0, t.accent);
            let st = TextStyle { size: 12.0, weight: 600, color: t.text, ..TextStyle::default() };
            p.text(&theme_name(name), RectF { x: card.x + 14.0, y: card.y + 34.0, w: card.w - 20.0, h: 18.0 }, &st);
            if look == Look::Pressed {
                p.round_rect(card, R_CARD - 1.0, Rgba(0, 0, 0, 0x30));
            }
            hits.push((card, Hit::Theme(name.to_string())));
        }
    }

    /// Every language as a chip; "Same as Windows" says which one that is.
    fn draw_languages(&self, p: &mut Painter, r: RectF, hits: &mut Vec<(RectF, Hit)>) {
        let in_row = languages_in_row(r.w);
        // The chips share the card's width.
        let w = (r.w - 2.0 * INSET - (in_row - 1) as f32 * LANG_GAP) / in_row as f32;
        let chosen = chosen_language(&self.cfg.general.language);
        for (i, (code, name)) in languages().into_iter().enumerate() {
            let x = r.x + INSET + (i % in_row) as f32 * (w + LANG_GAP);
            let chip = RectF { x, y: r.y + LANG_TOP + (i / in_row) as f32 * LANG_STEP, w, h: LANG_H };
            let system = code == crate::i18n::SYSTEM;
            let sub = system.then(|| crate::i18n::windows_lang().native_name());
            widgets::chip(p, &self.ptr, chip, if system { tr(name) } else { name }, sub, code == chosen);
            hits.push((chip, Hit::Language(code)));
        }
    }

    fn draw_muted(&self, p: &mut Painter, r: RectF, hits: &mut Vec<(RectF, Hit)>) {
        let muted = &self.cfg.notifications.muted_apps;
        let y = r.y + 58.0;
        if muted.is_empty() {
            let st = TextStyle { size: 12.0, color: faint(0x80), ..TextStyle::default() };
            p.text(tr("None. Use the bell-off button on a notification to mute its app."), RectF { x: r.x + INSET, y, w: r.w - 2.0 * INSET, h: 20.0 }, &st);
            return;
        }
        let st = TextStyle { size: 12.0, color: WHITE, ..TextStyle::default() };
        let mut x = r.x + INSET;
        for app in muted {
            let w = p.text_width(app, &st).ceil() + 40.0;
            let chip = RectF { x, y, w, h: 28.0 };
            p.round_rect(chip, R_CONTROL, faint(0x14));
            p.round_rect_stroke(chip, R_CONTROL, 1.0, faint(0x14));
            p.text(app, RectF { x: chip.x + 12.0, w: chip.w - 34.0, ..chip }, &st);
            let x_btn = RectF { x: chip.x + chip.w - 26.0, w: 24.0, ..chip };
            widgets::cross(p, &self.ptr, x_btn, 9.0);
            hits.push((x_btn, Hit::Unmute(app.clone())));
            x += w + 8.0;
        }
    }

    fn slider_of(&self, i: usize) -> Option<(&'static str, &'static str, f32, f32, f32)> {
        match self.pages[self.page].rows.get(i)?.control {
            Control::Slider { table, key, min, max, step, .. } => Some((table, key, min, max, step)),
            _ => None,
        }
    }
}

/// A tiny island as the logo, the app's name and "Settings".
fn draw_brand(p: &mut Painter) {
    let accent = p.theme.accent;
    p.round_rect(RectF { x: 22.0, y: 30.0, w: 34.0, h: 13.0 }, 6.5, Rgba(0, 0, 0, 0xFF));
    p.circle(49.0, 36.5, 2.6, accent);
    let title = TextStyle { size: 17.0, weight: 700, color: WHITE, ..TextStyle::default() };
    p.text("PixelPerch", RectF { x: 66.0, y: 24.0, w: 150.0, h: 24.0 }, &title);
    let sub = TextStyle { size: 11.5, color: faint(0x88), ..TextStyle::default() };
    p.text(tr("Settings"), RectF { x: 66.0, y: 45.0, w: 150.0, h: 16.0 }, &sub);
}

/// The page's title, large, with its one line under it.
fn draw_head(p: &mut Painter, page: &Page, x: f32, w: f32) {
    let title = TextStyle { size: 28.0, weight: 700, color: WHITE, ..TextStyle::default() };
    p.text(tr(page.title), RectF { x, y: TITLE_Y, w, h: 38.0 }, &title);
    let sub = TextStyle { size: 13.0, color: faint(0x9A), ..TextStyle::default() };
    p.text(tr(page.subtitle), RectF { x, y: SUBTITLE_Y, w, h: 20.0 }, &sub);
}

/// A row: without a description, and with one.
const ROW_H: f32 = 50.0;
const ROW_DESC_H: f32 = 64.0;

/// A slider's track, and the room for its value to its left.
const SLIDER_W: f32 = 220.0;
const VALUE_W: f32 = 80.0;

/// Theme cards.
const SWATCH_W: f32 = 104.0;
const SWATCH_GAP: f32 = 14.0;
const SWATCH_STEP: f32 = 76.0;

/// Language chips: from the row's top to the first, their least width and
/// their height, and the step from one line of them to the next.
const LANG_TOP: f32 = 60.0;
const LANG_W: f32 = 130.0;
const LANG_H: f32 = 42.0;
const LANG_GAP: f32 = 10.0;
const LANG_STEP: f32 = LANG_H + LANG_GAP;

fn languages_in_row(w: f32) -> usize {
    ((w - 2.0 * INSET + LANG_GAP) / (LANG_W + LANG_GAP)).max(1.0) as usize
}

/// The language row's height in a card this wide.
fn language_height(w: f32) -> f32 {
    LANG_TOP + languages().len().div_ceil(languages_in_row(w)) as f32 * LANG_STEP - LANG_GAP + 20.0
}

/// How many fit side by side in a row this wide.
fn themes_in_row(w: f32) -> usize {
    ((w - 2.0 * INSET + SWATCH_GAP) / (SWATCH_W + SWATCH_GAP)).max(1.0) as usize
}

fn row_height(r: &Row, w: f32, themes: usize) -> f32 {
    match r.control {
        Control::Themes => 66.0 + themes.div_ceil(themes_in_row(w)) as f32 * SWATCH_STEP,
        Control::Muted => 100.0,
        Control::DataFolder => 150.0,
        Control::Updates => 112.0,
        Control::Calendars => calendars::height(feeds::feeds().len()),
        Control::Language => language_height(w),
        _ if r.desc.is_empty() => ROW_H,
        _ => ROW_DESC_H,
    }
}

/// The words of a choice's options, in the current language.
fn labels(options: &[(&'static str, &'static str)]) -> Vec<&'static str> {
    options.iter().map(|(_, l)| tr(l)).collect()
}

/// With Windows' transparency off there is no acrylic: paint a deep
/// background with soft colour glows so the frosted cards still read as glass.
pub fn aurora(p: &mut Painter, w: f32, h: f32) {
    p.round_rect(RectF { x: 0.0, y: 0.0, w, h }, 0.0, Rgba(0x0E, 0x0E, 0x14, 0xFF));
    let a = p.theme.accent;
    for (cx, cy, r, c) in [
        (w * 0.85, h * 0.10, h * 0.70, Rgba(a.0, a.1, a.2, 0x40)),
        (w * 0.30, h * 1.00, h * 0.80, Rgba(0x8A, 0x3F, 0xFC, 0x55)),
        (w * 0.02, h * 0.15, h * 0.45, Rgba(0xFF, 0x3D, 0x9A, 0x38)),
    ] {
        p.glow(cx, cy, r, c);
    }
}

fn draw_data(p: &mut Painter, ptr: &Pointer, r: RectF, hits: &mut Vec<(RectF, Hit)>) {
    let mono = TextStyle { size: 12.0, color: faint(0xD8), mono: true, ..TextStyle::default() };
    let dir = config::data_dir();
    p.text(&dir.to_string_lossy(), RectF { x: r.x + INSET, y: r.y + 58.0, w: r.w - 2.0 * INSET, h: 18.0 }, &mono);
    draw_buttons(p, ptr, r.x + INSET, r.y + 86.0, [(tr("Open data folder"), Hit::OpenData), (tr("Open config file"), Hit::OpenConfig)], hits);
    let ident = if crate::notifications::listener::has_package_identity() { tr("Notifications: set up") } else { tr("Notifications: not set up yet: see the Notifications tab") };
    let st = TextStyle { size: 11.5, color: faint(0x88), ..TextStyle::default() };
    p.text(ident, RectF { x: r.x + INSET, y: r.y + 124.0, w: r.w - 2.0 * INSET, h: 18.0 }, &st);
}

fn draw_buttons<const N: usize>(p: &mut Painter, ptr: &Pointer, mut x: f32, y: f32, all: [(&str, Hit); N], hits: &mut Vec<(RectF, Hit)>) {
    for (label, hit) in all {
        let b = widgets::button(p, ptr, x, y, label);
        hits.push((b, hit));
        x += b.w + 10.0;
    }
}

/// Where things stand (if there is anything to say), and what the button is for.
fn update_words(s: &Status) -> (Option<String>, &'static str, Hit) {
    let check = |words: &str| ((!words.is_empty()).then(|| words.to_string()), tr("Check for updates"), Hit::CheckUpdate);
    match s {
        Status::Unknown if crate::store::STORE => check(tr("Updates come from the Microsoft Store")),
        Status::Unknown => check(""),
        Status::Looking => check(tr("Looking…")),
        Status::Latest => check(tr("This is the newest")),
        Status::Trouble => check(tr("GitHub couldn't be asked")),
        Status::Ready(o) => (Some(trf("{} is ready", &[&o.version])), tr("Install and restart"), Hit::InstallUpdate),
    }
}

fn draw_updates(p: &mut Painter, ptr: &Pointer, r: RectF, status: &Status, hits: &mut Vec<(RectF, Hit)>) {
    let (words, label, hit) = update_words(status);
    let st = TextStyle { size: 12.0, color: faint(0xD8), ..TextStyle::default() };
    let version = trf("Version {}", &[&env!("CARGO_PKG_VERSION")]);
    let line = match words {
        Some(w) => format!("{version} · {w}"),
        None => version,
    };
    p.text(&line, RectF { x: r.x + INSET, y: r.y + 40.0, w: r.w - 2.0 * INSET, h: 18.0 }, &st);
    draw_buttons(p, ptr, r.x + INSET, r.y + 68.0, [(label, hit), (tr("Project page"), Hit::Project)], hits);
}

/// What a theme card says: the built-in ones in the current language,
/// one of the user's own as it is named.
fn theme_name(name: &str) -> String {
    let builtin = match name {
        config::WALLPAPER_THEME => k!("Wallpaper"),
        "glass" => k!("Glass"),
        "black" => k!("Black"),
        "graphite" => k!("Graphite"),
        "light" => k!("Light"),
        "ocean" => k!("Ocean"),
        "forest" => k!("Forest"),
        "sunset" => k!("Sunset"),
        "rose" => k!("Rose"),
        "violet" => k!("Violet"),
        _ => return capitalise(name),
    };
    tr(builtin).to_string()
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn read_config() -> Config {
    let text = std::fs::read_to_string(config::config_path()).unwrap_or_default();
    config::parse(&text).unwrap_or_default()
}

fn shell_open(path: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(path), None, None, SW_SHOWNORMAL);
    }
}

/// Where each row starts below the top of the page's content, and how tall
/// it all is: the rows of a card touch, and cards stand `CARD_GAP` apart.
fn stack(heights: &[f32], cards: &[Range<usize>]) -> (Vec<f32>, f32) {
    let mut ys = vec![0.0; heights.len()];
    let mut y = 0.0;
    for (k, card) in cards.iter().enumerate() {
        if k > 0 {
            y += CARD_GAP;
        }
        for i in card.clone() {
            ys[i] = y;
            y += heights[i];
        }
    }
    (ys, y)
}

/// The place of the topmost thing under the pointer, if any.
fn under(hits: &[(RectF, Hit)], at: Option<(f32, f32)>) -> Option<RectF> {
    let (x, y) = at?;
    hits.iter().rev().map(|(r, _)| *r).find(|r| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window at its first size, less the title bar.
    const W: f32 = START_W;
    const H: f32 = START_H - 32.0;

    fn view(title: &str, ptr: Pointer) -> View {
        let pages = pages();
        let page = pages.iter().position(|p| p.title == title).expect("page");
        let mut v = View { pages, page, cfg: Config::default(), scroll: 0.0, drag: None, provider: 0, ptr, size: (W, H) };
        v.clamp_scroll();
        v
    }

    fn drawn(name: &str, v: &View) -> Vec<(RectF, Hit)> {
        let mut hits = Vec::new();
        crate::ui::painter::shot::take(name, W as u32, H as u32, |p| v.draw(p, true, &mut hits));
        hits
    }

    #[test]
    fn every_page_draws_inside_the_window() {
        for page in pages() {
            let hits = drawn("settings-any", &view(page.title, Pointer::default()));
            assert!(hits.iter().any(|(_, h)| !matches!(h, Hit::Nav(_))), "{}", page.title);
            for (r, h) in &hits {
                assert!(r.x >= 0.0 && r.x + r.w <= W && r.y + r.h > 0.0, "{}: {h:?} at {r:?}", page.title);
            }
        }
    }

    #[test]
    fn a_switch_flips_from_anywhere_on_its_row() {
        let hits = drawn("settings-general", &view("General", Pointer::default()));
        let (r, _) = hits.iter().find(|(_, h)| matches!(h, Hit::Toggle("general", "start_with_windows", _))).expect("switch row");
        assert!(r.w > W - SIDEBAR_W - 2.0 * PAD - 1.0 && r.h >= ROW_H, "{r:?}");
    }

    /// Run with NP_SHOTS set to look at them.
    /// Long and non-Latin text in the Settings window. Run alone with NP_SHOTS
    /// set: it changes the app's language while it draws.
    #[test]
    #[ignore]
    fn picture_settings_languages() {
        use crate::i18n::{Lang, set};
        for (lang, name) in [(Lang::Ja, "ja"), (Lang::Hi, "hi"), (Lang::De, "de"), (Lang::Ru, "ru"), (Lang::ZhCn, "zh"), (Lang::Ko, "ko")] {
            set(lang);
            drawn(&format!("settings-taskbar-{name}"), &view("Taskbar", Pointer::default()));
        }
        set(Lang::En);
    }

    #[test]
    #[ignore = "pictures to look at"]
    fn picture_settings() {
        let at = |x: f32, y: f32| Pointer { at: Some((x, y)), down: false };
        drawn("settings-general", &view("General", at(600.0, 140.0)));
        let mut language = view("General", at(560.0, 560.0));
        language.scroll = f32::MAX;
        language.clamp_scroll();
        drawn("settings-language", &language);
        drawn("settings-appearance", &view("Appearance", at(120.0, 98.0)));
        drawn("settings-taskbar", &view("Taskbar", Pointer { at: Some((697.0, 282.0)), down: true }));
        drawn("settings-tabs", &view("Tabs", at(780.0, 190.0)));
        drawn("settings-data", &view("Data & about", at(330.0, 205.0)));
        drawn("settings-calendar", &view("Calendar", Pointer::default()));
        let mut narrow = view("Taskbar", at(330.0, 210.0));
        narrow.size = (MIN_W, MIN_H - 32.0);
        let mut hits = Vec::new();
        crate::ui::painter::shot::take("settings-narrow", MIN_W as u32, (MIN_H - 32.0) as u32, |p| narrow.draw(p, true, &mut hits));
    }

    #[test]
    fn rows_of_a_card_touch_and_cards_stand_apart() {
        let (ys, total) = stack(&[50.0, 64.0, 50.0, 120.0], &[0..2, 2..3, 3..4]);
        assert_eq!(ys, [0.0, 50.0, 114.0 + CARD_GAP, 164.0 + 2.0 * CARD_GAP]);
        assert_eq!(total, 284.0 + 2.0 * CARD_GAP);
        assert_eq!(stack(&[], &[]), (vec![], 0.0));
    }

    #[test]
    fn the_pointer_is_over_the_topmost_thing() {
        let a = RectF { x: 0.0, y: 0.0, w: 100.0, h: 40.0 };
        let b = RectF { x: 60.0, y: 10.0, w: 20.0, h: 20.0 };
        let hits = [(a, Hit::Nav(0)), (b, Hit::OpenData)];
        assert_eq!(under(&hits, Some((70.0, 20.0))), Some(b));
        assert_eq!(under(&hits, Some((10.0, 20.0))), Some(a));
        assert_eq!(under(&hits, Some((10.0, 50.0))), None);
        assert_eq!(under(&hits, None), None);
    }
}
