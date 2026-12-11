//! The compositor visual tree for the island.
//!
//! ```text
//! root (ContainerVisual, window-sized)
//! └── island (ContainerVisual, rounded geometric clip)
//!     ├── backdrop (SpriteVisual: host-backdrop blur, or solid colour)
//!     ├── tint     (SpriteVisual: theme tint colour over the blur)
//!     ├── hl_layer (ContainerVisual, pinned to the window like content)
//!     │   └── hl   (SpriteVisual: rounded hover highlight; taskbar)
//!     └── content  (SpriteVisual: D2D drawing surface)
//! └── shoulders (two corner pieces for the hanging notch; see shoulder.rs)
//! ```
//!
//! Size, offset and corner radius are animated by the compositor itself
//! (spring animations), so the app does no per-frame work.

use windows::Foundation::Numerics::{Vector2, Vector3};
use windows::Foundation::{IReference, TimeSpan, TypedEventHandler};
use windows::Graphics::SizeInt32;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    AnimationIterationBehavior, CompositionBatchTypes, CompositionBrush, CompositionColorBrush, CompositionDrawingSurface,
    CompositionMappingMode, CompositionPropertySet, CompositionRoundedRectangleGeometry, CompositionSpriteShape, CompositionStretch,
    Compositor, ContainerVisual, ShapeVisual, SpriteVisual, Vector2KeyFrameAnimation, Vector3KeyFrameAnimation,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{HSTRING, Interface, Result};

use crate::config::{Backdrop, Rgba, Theme};
use crate::events::WM_APP_ANIM_DONE;
use crate::render::device::RenderDevice;
use crate::render::shoulder::{Edge, Shoulders, body_clip};

/// Spring feel: organic iPhone Dynamic Island bloom on expand, crisp settle on shrink.
const SPRING_EXPAND_DAMPING: f32 = 0.72;
const SPRING_EXPAND_PERIOD_100NS: i64 = 600_000; // 60 ms
const SPRING_SHRINK_DAMPING: f32 = 0.82;
const SPRING_SHRINK_PERIOD_100NS: i64 = 500_000; // 50 ms
const SPRING_DAMPING: f32 = 0.82;
const SPRING_PERIOD_100NS: i64 = 450_000; // 45 ms

pub struct IslandVisual {
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    island: ContainerVisual,
    geometry: CompositionRoundedRectangleGeometry,
    backdrop: SpriteVisual,
    tint: SpriteVisual,
    /// Subtle top-down specular sheen for iPhone-like Liquid Glass.
    sheen: SpriteVisual,
    /// Luminous diagonal glass rim synchronized with `geometry`.
    rim: ShapeVisual,
    glass_on: bool,
    hover_pulsed: bool,
    content: SpriteVisual,
    body: SpriteVisual,
    /// The glass highlight under the hovered taskbar icon.
    hl: SpriteVisual,
    hl_geo: CompositionRoundedRectangleGeometry,
    hl_brush: Option<(Rgba, CompositionColorBrush)>,
    hl_on: bool,
    surface: CompositionDrawingSurface,
    surface_size: (u32, u32),
    body_surface: CompositionDrawingSurface,
    body_surface_size: (u32, u32),
    /// Equaliser bars shown on the closed island while music plays; animated
    /// by the compositor so the app does no per-frame work.
    bars: ContainerVisual,
    bar_sprites: Vec<SpriteVisual>,
    bar_brush: Option<(Rgba, CompositionColorBrush)>,
    bar_place: Option<(f32, f32, f32, f32)>,
    bars_on: bool,
    hwnd: isize,
    dev_compositor: windows::UI::Composition::Compositor,
    shoulders: Shoulders,
    /// `at`: where the content's corner is in the window. The content stays
    /// there while the island's offset springs.
    anchor: CompositionPropertySet,
    /// The content is drawn from the island's corner (see
    /// `content_from_island`), not the window's.
    content_from_island: bool,
    /// Where the content goes once a shrink has settled (`settle_content`):
    /// it stays put while it fades out.
    content_after: Option<Vector3>,
    /// The island's size as last set.
    shape_size: Vector2,
    /// How long its animations take next to the usual ones.
    pace: f32,
}

fn color(c: Rgba) -> Color {
    Color { A: c.3, R: c.0, G: c.1, B: c.2 }
}

/// The hover highlight's fade in and out.
const HIGHLIGHT_FADE_MS: i64 = 120;
/// A popup's entrance: it grows from this scale while fading in, and leaves
/// shrinking back to it while fading out (ms).
const POP_SCALE: f32 = 0.92;
const POP_IN_MS: i64 = 140;
const POP_OUT_MS: i64 = 120;
/// The shortest an animation can be.
const AT_ONCE: TimeSpan = TimeSpan { duration: 10_000 };
/// A sliding dock's fade.
const SLIDE_FADE_MS: i64 = 200;

/// Puts a property somewhere at once. Setting it plainly is ignored while a
/// spring still moves it, even after `StopAnimation`: it stays wherever the
/// spring had taken it. An animation that stands still takes over for sure,
/// but a spring started at once after it starts from the plain value: set
/// both.
fn at_once2(c: &Compositor, v: Vector2) -> Result<Vector2KeyFrameAnimation> {
    let a = c.CreateVector2KeyFrameAnimation()?;
    a.InsertKeyFrame(0.0, v)?;
    a.InsertKeyFrame(1.0, v)?;
    a.SetDuration(AT_ONCE)?;
    Ok(a)
}

fn at_once3(c: &Compositor, v: Vector3) -> Result<Vector3KeyFrameAnimation> {
    let a = c.CreateVector3KeyFrameAnimation()?;
    a.InsertKeyFrame(0.0, v)?;
    a.InsertKeyFrame(1.0, v)?;
    a.SetDuration(AT_ONCE)?;
    Ok(a)
}

/// A spring's period, `pace` times the usual.
fn period(base_100ns: i64, pace: f32) -> TimeSpan {
    TimeSpan { duration: (base_100ns as f32 * pace) as i64 }
}

fn spring2_with(c: &Compositor, damping: f32, period_100ns: i64, pace: f32, v: Vector2) -> Result<windows::UI::Composition::SpringVector2NaturalMotionAnimation> {
    let a = c.CreateSpringVector2Animation()?;
    a.SetFinalValue(&IReference::from(v))?;
    a.SetDampingRatio(damping)?;
    a.SetPeriod(period(period_100ns, pace))?;
    Ok(a)
}

fn spring3_with(c: &Compositor, damping: f32, period_100ns: i64, pace: f32, v: Vector3) -> Result<windows::UI::Composition::SpringVector3NaturalMotionAnimation> {
    let a = c.CreateSpringVector3Animation()?;
    a.SetFinalValue(&IReference::from(v))?;
    a.SetDampingRatio(damping)?;
    a.SetPeriod(period(period_100ns, pace))?;
    Ok(a)
}

fn spring2(c: &windows::UI::Composition::Compositor, pace: f32, v: Vector2) -> Result<windows::UI::Composition::SpringVector2NaturalMotionAnimation> {
    spring2_with(c, SPRING_DAMPING, SPRING_PERIOD_100NS, pace, v)
}

fn spring3(c: &windows::UI::Composition::Compositor, pace: f32, v: Vector3) -> Result<windows::UI::Composition::SpringVector3NaturalMotionAnimation> {
    spring3_with(c, SPRING_DAMPING, SPRING_PERIOD_100NS, pace, v)
}

fn build_sheen_brush(c: &Compositor) -> Result<CompositionBrush> {
    let b = c.CreateLinearGradientBrush()?;
    b.SetMappingMode(CompositionMappingMode::Relative)?;
    b.SetStartPoint(Vector2 { x: 0.0, y: 0.0 })?;
    b.SetEndPoint(Vector2 { x: 0.0, y: 1.0 })?;
    let stops = b.ColorStops()?;
    for (off, a) in [(0.0, 0x26), (0.28, 0x09), (0.62, 0x00), (1.0, 0x0A)] {
        stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(off, Color { A: a, R: 255, G: 255, B: 255 })?)?;
    }
    b.cast()
}

fn build_rim_brush(c: &Compositor) -> Result<CompositionBrush> {
    let b = c.CreateLinearGradientBrush()?;
    b.SetMappingMode(CompositionMappingMode::Relative)?;
    b.SetStartPoint(Vector2 { x: 0.0, y: 0.0 })?;
    b.SetEndPoint(Vector2 { x: 1.0, y: 1.0 })?;
    let stops = b.ColorStops()?;
    for (off, a) in [(0.0, 0x62), (0.45, 0x1A), (1.0, 0x30)] {
        stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(off, Color { A: a, R: 255, G: 255, B: 255 })?)?;
    }
    b.cast()
}

fn fade(c: &windows::UI::Composition::Compositor, pace: f32, to: f32, ms: i64) -> Result<windows::UI::Composition::ScalarKeyFrameAnimation> {
    let a = c.CreateScalarKeyFrameAnimation()?;
    a.InsertKeyFrame(1.0, to)?;
    a.SetDuration(TimeSpan { duration: (ms as f32 * pace) as i64 * 10_000 })?;
    Ok(a)
}

impl IslandVisual {
    pub fn new(dev: &RenderDevice, hwnd: HWND) -> Result<Self> {
        Self::build(dev, hwnd, true)
    }

    /// Drawn beneath what Windows itself puts on the window (live previews
    /// of other windows).
    pub fn beneath(dev: &RenderDevice, hwnd: HWND) -> Result<Self> {
        Self::build(dev, hwnd, false)
    }

    fn build(dev: &RenderDevice, hwnd: HWND, topmost: bool) -> Result<Self> {
        let c = &dev.compositor;
        let interop: ICompositorDesktopInterop = c.cast()?;
        let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, topmost)? };

        let root = c.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(Vector2 { x: 1.0, y: 1.0 })?;
        target.SetRoot(&root)?;

        let island = c.CreateContainerVisual()?;
        let geometry = c.CreateRoundedRectangleGeometry()?;
        let clip = c.CreateGeometricClipWithGeometry(&geometry)?;
        island.SetClip(&clip)?;
        root.Children()?.InsertAtTop(&island)?;

        let full = Vector2 { x: 1.0, y: 1.0 };
        let backdrop = c.CreateSpriteVisual()?;
        backdrop.SetRelativeSizeAdjustment(full)?;
        let tint = c.CreateSpriteVisual()?;
        tint.SetRelativeSizeAdjustment(full)?;
        let sheen = c.CreateSpriteVisual()?;
        sheen.SetRelativeSizeAdjustment(full)?;
        sheen.SetBrush(&build_sheen_brush(c)?)?;
        sheen.SetIsVisible(false)?;
        let rim = c.CreateShapeVisual()?;
        rim.SetRelativeSizeAdjustment(full)?;
        rim.SetIsVisible(false)?;
        let rim_shape: CompositionSpriteShape = c.CreateSpriteShapeWithGeometry(&geometry)?;
        rim_shape.SetStrokeThickness(1.35)?;
        rim_shape.SetStrokeBrush(&build_rim_brush(c)?)?;
        rim.Shapes()?.Append(&rim_shape)?;
        let content = c.CreateSpriteVisual()?;
        let body = c.CreateSpriteVisual()?;
        body.SetIsVisible(false)?;
        let hl_layer = c.CreateContainerVisual()?;
        let hl = c.CreateSpriteVisual()?;
        hl.SetOpacity(0.0)?;
        let hl_geo = c.CreateRoundedRectangleGeometry()?;
        hl.SetClip(&c.CreateGeometricClipWithGeometry(&hl_geo)?)?;
        // The clip follows the highlight's (animated) size.
        let follow = c.CreateExpressionAnimationWithExpression(&HSTRING::from("hl.Size"))?;
        follow.SetReferenceParameter(&HSTRING::from("hl"), &hl)?;
        hl_geo.StartAnimation(&HSTRING::from("Size"), &follow)?;
        hl_layer.Children()?.InsertAtTop(&hl)?;
        let kids = island.Children()?;
        kids.InsertAtTop(&backdrop)?;
        kids.InsertAtTop(&tint)?;
        kids.InsertAtTop(&sheen)?;
        kids.InsertAtTop(&hl_layer)?;
        kids.InsertAtTop(&content)?;
        kids.InsertAtTop(&body)?;
        let bars = c.CreateContainerVisual()?;
        bars.SetIsVisible(false)?;
        kids.InsertAtTop(&bars)?;
        kids.InsertAtTop(&rim)?;

        let surface = dev.create_surface(1.0, 1.0)?;
        bind_surface(c, &content, &surface)?;
        let body_surface = dev.create_surface(1.0, 1.0)?;
        bind_surface(c, &body, &body_surface)?;

        // Keep the content where the island is going while the island's
        // offset animates, so the clip reveals/hides it instead of sliding it.
        let shoulders = Shoulders::new(c, &dev.d2d_factory, &root, &island)?;
        let anchor = c.CreatePropertySet()?;
        anchor.InsertVector3(&HSTRING::from("at"), Vector3::default())?;
        anchor.InsertScalar(&HSTRING::from("slide"), 0.0)?;
        anchor.InsertScalar(&HSTRING::from("body_y"), 0.0)?;
        let pin = c.CreateExpressionAnimationWithExpression(&HSTRING::from("anchor.at - island.Offset"))?;
        pin.SetReferenceParameter(&HSTRING::from("island"), &island)?;
        pin.SetReferenceParameter(&HSTRING::from("anchor"), &anchor)?;
        let pin_body = c.CreateExpressionAnimationWithExpression(&HSTRING::from("anchor.at - island.Offset + Vector3(anchor.slide, anchor.body_y, 0)"))?;
        pin_body.SetReferenceParameter(&HSTRING::from("island"), &island)?;
        pin_body.SetReferenceParameter(&HSTRING::from("anchor"), &anchor)?;
        content.StartAnimation(&HSTRING::from("Offset"), &pin)?;
        body.StartAnimation(&HSTRING::from("Offset"), &pin_body)?;
        hl_layer.StartAnimation(&HSTRING::from("Offset"), &pin)?;

        Ok(Self {
            _target: target,
            root,
            island,
            geometry,
            backdrop,
            tint,
            sheen,
            rim,
            glass_on: false,
            hover_pulsed: false,
            content,
            body,
            hl,
            hl_geo,
            hl_brush: None,
            hl_on: false,
            surface,
            surface_size: (1, 1),
            body_surface,
            body_surface_size: (1, 1),
            bars,
            bar_sprites: Vec::new(),
            bar_brush: None,
            bar_place: None,
            bars_on: false,
            hwnd: hwnd.0 as isize,
            dev_compositor: c.clone(),
            shoulders,
            anchor,
            content_from_island: false,
            content_after: None,
            shape_size: Vector2 { x: 0.0, y: 0.0 },
            pace: 1.0,
        })
    }

    /// Makes its animations take `pace` times as long (1 is the usual).
    /// The content is drawn from the island's own corner and goes where the
    /// island goes (the notch, whose window has room for every size). Others
    /// draw from the window's corner.
    pub fn content_from_island(&mut self) {
        self.content_from_island = true;
    }

    /// A shrink has settled: the content goes where the island now is.
    pub fn settle_content(&mut self) -> Result<()> {
        match self.content_after.take() {
            Some(at) => self.anchor.InsertVector3(&HSTRING::from("at"), at),
            None => Ok(()),
        }
    }

    pub fn set_pace(&mut self, pace: f32) {
        self.pace = pace.clamp(0.25, 4.0);
    }

    fn update_glass_chrome(&self) -> Result<()> {
        let show = self.glass_on && self.shape_size.y >= 12.0;
        self.sheen.SetIsVisible(show)?;
        self.rim.SetIsVisible(show)
    }

    pub fn set_theme(&mut self, t: &Theme) -> Result<()> {
        let c = &self.dev_compositor;
        self.glass_on = matches!(t.backdrop, Backdrop::Glass);
        match t.backdrop {
            // Transparency effects off: Windows would paint the blur as a flat
            // colour, so show the desktop through a denser tint instead.
            Backdrop::Glass if !super::transparency_enabled() => {
                let tint: CompositionBrush = c.CreateColorBrushWithColor(color(super::glass_tint(t.tint, false)))?.cast()?;
                self.backdrop.SetBrush(None::<&CompositionBrush>)?;
                self.tint.SetBrush(&tint)?;
                self.shoulders.set_brushes(&tint, None)?;
            }
            Backdrop::Glass => {
                let back: CompositionBrush = c.CreateHostBackdropBrush()?.cast()?;
                let tint: CompositionBrush = c.CreateColorBrushWithColor(color(t.tint))?.cast()?;
                self.backdrop.SetBrush(&back)?;
                self.tint.SetBrush(&tint)?;
                self.shoulders.set_brushes(&back, Some(&tint))?;
            }
            Backdrop::Solid => {
                let back: CompositionBrush = c.CreateColorBrushWithColor(color(t.tint))?.cast()?;
                self.backdrop.SetBrush(&back)?;
                self.tint.SetBrush(None::<&CompositionBrush>)?;
                self.shoulders.set_brushes(&back, None)?;
            }
        }
        self.update_glass_chrome()
    }

    /// Shows or hides the whole island (fullscreen apps, tray "Pause").
    pub fn set_visible(&self, visible: bool) -> Result<()> {
        self.root.SetIsVisible(visible)
    }

    /// Sets the island's size, its offset inside the window and its corner
    /// radius (all physical pixels). An island that `hang`s from an edge has
    /// square corners on that edge (flush with the screen) and, with
    /// `shoulder` > 0, curved shoulders at both ends of the body there.
    /// With `animate`, the compositor springs to the new values and
    /// `WM_APP_ANIM_DONE` is posted when it settles.
    pub fn set_shape(&mut self, size: Vector2, offset: Vector2, radius: f32, hang: Option<Edge>, shoulder: f32, animate: bool) -> Result<()> {
        let r = Vector2 { x: radius, y: radius };
        let off3 = Vector3 { x: offset.x, y: offset.y, z: 0.0 };
        let (geo_off, geo_size) = body_clip(hang, size, radius, shoulder);
        let sh = if hang.is_some() { shoulder } else { 0.0 };
        self.shoulders.set_size(hang.unwrap_or(Edge::Top), sh)?;
        if self.content_from_island {
            let shrinks = animate && size.x * size.y < self.shape_size.x * self.shape_size.y;
            if shrinks {
                self.content_after = Some(off3);
            } else {
                self.content_after = None;
                self.anchor.InsertVector3(&HSTRING::from("at"), off3)?;
            }
        }
        let grows = size.x * size.y >= self.shape_size.x * self.shape_size.y;
        self.shape_size = size;
        self.update_glass_chrome()?;
        let _ = self.set_hover_pulse(false);
        let c = &self.dev_compositor;
        if !animate {
            self.island.SetSize(size)?;
            self.island.SetOffset(off3)?;
            self.geometry.SetSize(geo_size)?;
            self.geometry.SetOffset(geo_off)?;
            self.geometry.SetCornerRadius(r)?;
            self.island.StartAnimation(&HSTRING::from("Size"), &at_once2(c, size)?)?;
            self.island.StartAnimation(&HSTRING::from("Offset"), &at_once3(c, off3)?)?;
            self.geometry.StartAnimation(&HSTRING::from("Size"), &at_once2(c, geo_size)?)?;
            self.geometry.StartAnimation(&HSTRING::from("Offset"), &at_once2(c, geo_off)?)?;
            return self.geometry.StartAnimation(&HSTRING::from("CornerRadius"), &at_once2(c, r)?);
        }

        let (damping, period_100ns) = if grows {
            (SPRING_EXPAND_DAMPING, SPRING_EXPAND_PERIOD_100NS)
        } else {
            (SPRING_SHRINK_DAMPING, SPRING_SHRINK_PERIOD_100NS)
        };
        let batch = c.CreateScopedBatch(CompositionBatchTypes::Animation)?;
        self.island.StartAnimation(&HSTRING::from("Size"), &spring2_with(c, damping, period_100ns, self.pace, size)?)?;
        self.island.StartAnimation(&HSTRING::from("Offset"), &spring3_with(c, damping, period_100ns, self.pace, off3)?)?;
        self.geometry.StartAnimation(&HSTRING::from("Size"), &spring2_with(c, damping, period_100ns, self.pace, geo_size)?)?;
        self.geometry.StartAnimation(&HSTRING::from("Offset"), &spring2_with(c, damping, period_100ns, self.pace, geo_off)?)?;
        self.geometry.StartAnimation(&HSTRING::from("CornerRadius"), &spring2_with(c, damping, period_100ns, self.pace, r)?)?;
        batch.End()?;

        let hwnd = self.hwnd;
        batch.Completed(&TypedEventHandler::new(move |_, _| {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_ANIM_DONE, WPARAM(0), LPARAM(0));
            }
            Ok(())
        }))?;
        Ok(())
    }

    /// Moves the hover highlight to `r` (physical px, window coordinates),
    /// gliding there with the island's spring if it is already showing;
    /// `None` fades it out.
    pub fn set_highlight(&mut self, r: Option<crate::layout::RectF>, radius: f32, col: Rgba) -> Result<()> {
        let c = &self.dev_compositor;
        let Some(r) = r else {
            if self.hl_on {
                self.hl_on = false;
                self.hl.StartAnimation(&HSTRING::from("Opacity"), &fade(c, self.pace, 0.0, HIGHLIGHT_FADE_MS)?)?;
            }
            return Ok(());
        };
        match &mut self.hl_brush {
            Some((c_prev, brush)) => {
                if *c_prev != col {
                    brush.SetColor(color(col))?;
                    *c_prev = col;
                }
            }
            None => {
                let brush = c.CreateColorBrushWithColor(color(col))?;
                self.hl.SetBrush(&brush)?;
                self.hl_brush = Some((col, brush));
            }
        }
        self.hl_geo.SetCornerRadius(Vector2 { x: radius, y: radius })?;
        let off = Vector3 { x: r.x, y: r.y, z: 0.0 };
        let size = Vector2 { x: r.w, y: r.h };
        if self.hl_on {
            self.hl.StartAnimation(&HSTRING::from("Offset"), &spring3(c, self.pace, off)?)?;
            self.hl.StartAnimation(&HSTRING::from("Size"), &spring2(c, self.pace, size)?)?;
        } else {
            self.hl.SetOffset(off)?;
            self.hl.SetSize(size)?;
            self.hl.StartAnimation(&HSTRING::from("Offset"), &at_once3(c, off)?)?;
            self.hl.StartAnimation(&HSTRING::from("Size"), &at_once2(c, size)?)?;
            self.hl.StartAnimation(&HSTRING::from("Opacity"), &fade(c, self.pace, 1.0, HIGHLIGHT_FADE_MS)?)?;
            self.hl_on = true;
        }
        Ok(())
    }

    /// Springs the whole visual to `by` px from its place, fading to
    /// `opacity`. With `notify`, `WM_APP_ANIM_DONE` is posted when it
    /// settles.
    pub fn slide(&self, by: Vector2, opacity: f32, notify: bool) -> Result<()> {
        let c = &self.dev_compositor;
        let to = Vector3 { x: by.x, y: by.y, z: 0.0 };
        let batch = c.CreateScopedBatch(CompositionBatchTypes::Animation)?;
        self.root.StartAnimation(&HSTRING::from("Offset"), &spring3(c, self.pace, to)?)?;
        self.root.StartAnimation(&HSTRING::from("Opacity"), &fade(c, self.pace, opacity, SLIDE_FADE_MS)?)?;
        batch.End()?;
        if notify {
            let hwnd = self.hwnd;
            batch.Completed(&TypedEventHandler::new(move |_, _| {
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_ANIM_DONE, WPARAM(0), LPARAM(0));
                }
                Ok(())
            }))?;
        }
        Ok(())
    }

    /// Springs the whole visual in from `origin` (px, from the window's
    /// corner), growing and fading in; with `open` false, shrinks it back
    /// toward `origin` and fades it out.
    pub fn pop(&self, origin: Vector2, open: bool) -> Result<()> {
        let c = &self.dev_compositor;
        self.root.SetCenterPoint(Vector3 { x: origin.x, y: origin.y, z: 0.0 })?;
        let small = Vector3 { x: POP_SCALE, y: POP_SCALE, z: 1.0 };
        if open {
            self.root.SetOpacity(0.0)?;
            self.root.SetScale(small)?;
            self.root.StartAnimation(&HSTRING::from("Scale"), &spring3(c, self.pace, Vector3 { x: 1.0, y: 1.0, z: 1.0 })?)?;
            self.root.StartAnimation(&HSTRING::from("Opacity"), &fade(c, self.pace, 1.0, POP_IN_MS)?)
        } else {
            self.root.StartAnimation(&HSTRING::from("Scale"), &spring3(c, self.pace, small)?)?;
            self.root.StartAnimation(&HSTRING::from("Opacity"), &fade(c, self.pace, 0.0, POP_OUT_MS)?)
        }
    }

    /// Shows or hides the separate tab body layer below the tab bar.
    pub fn set_body_visible(&self, on: bool) -> Result<()> {
        self.body.SetIsVisible(on)
    }

    /// Sets the vertical offset (physical px) of the tab body layer relative to `anchor.at`.
    pub fn set_body_y(&self, y: f32) -> Result<()> {
        self.anchor.InsertScalar(&HSTRING::from("body_y"), y)
    }

    /// Sets the content layer's opacity at once (stops any running fade).
    pub fn set_content_opacity(&self, v: f32) -> Result<()> {
        self.content.StopAnimation(&HSTRING::from("Opacity"))?;
        self.content.SetOpacity(v)?;
        self.body.StopAnimation(&HSTRING::from("Opacity"))?;
        self.body.SetOpacity(v)
    }

    /// Fades a single visual's opacity to `to` over `duration_ms`, after `delay_ms`.
    fn fade_visual(&self, visual: &SpriteVisual, to: f32, duration_ms: i64, delay_ms: i64) -> Result<()> {
        let a = self.dev_compositor.CreateScalarKeyFrameAnimation()?;
        a.InsertKeyFrame(1.0, to)?;
        a.SetDuration(TimeSpan { duration: duration_ms * 10_000 })?;
        a.SetDelayTime(TimeSpan { duration: delay_ms * 10_000 })?;
        visual.StartAnimation(&HSTRING::from("Opacity"), &a)
    }

    /// Fades the content and body layers to `to` over `duration_ms`, after `delay_ms`.
    pub fn fade_content(&self, to: f32, duration_ms: i64, delay_ms: i64) -> Result<()> {
        self.fade_visual(&self.content, to, duration_ms, delay_ms)?;
        self.fade_visual(&self.body, to, duration_ms, delay_ms)
    }

    /// Organic Dynamic Island content bloom: pairs opacity fade with subtle scale spring.
    pub fn bloom_content(&self, open: bool, duration_ms: i64, delay_ms: i64) -> Result<()> {
        let c = &self.dev_compositor;
        self.content.SetCenterPoint(Vector3 { x: self.surface_size.0 as f32 / 2.0, y: 0.0, z: 0.0 })?;
        self.body.SetCenterPoint(Vector3 { x: self.body_surface_size.0 as f32 / 2.0, y: 0.0, z: 0.0 })?;
        if open {
            let start = Vector3 { x: 0.94, y: 0.94, z: 1.0 };
            let end = Vector3 { x: 1.0, y: 1.0, z: 1.0 };
            self.content.SetScale(start)?;
            self.body.SetScale(start)?;
            self.content.StartAnimation(&HSTRING::from("Scale"), &spring3_with(c, 0.78, 520_000, self.pace, end)?)?;
            self.body.StartAnimation(&HSTRING::from("Scale"), &spring3_with(c, 0.78, 520_000, self.pace, end)?)?;
            self.fade_content(1.0, duration_ms, delay_ms)
        } else {
            let end = Vector3 { x: 0.96, y: 0.96, z: 1.0 };
            self.content.StartAnimation(&HSTRING::from("Scale"), &spring3_with(c, 0.85, 420_000, self.pace, end)?)?;
            self.body.StartAnimation(&HSTRING::from("Scale"), &spring3_with(c, 0.85, 420_000, self.pace, end)?)?;
            self.fade_content(0.0, duration_ms, delay_ms)
        }
    }

    /// Resets content and body scale back to 1:1 after a shrink settles.
    pub fn reset_content_scale(&self) -> Result<()> {
        let one = Vector3 { x: 1.0, y: 1.0, z: 1.0 };
        self.content.StopAnimation(&HSTRING::from("Scale"))?;
        self.content.SetScale(one)?;
        self.body.StopAnimation(&HSTRING::from("Scale"))?;
        self.body.SetScale(one)
    }

    /// Directional spring slide + fade on the tab body only (`dir`: +1 from right, -1 from left).
    /// The top tab bar in `content` stays stationary.
    pub fn slide_content(&self, dir: f32) -> Result<()> {
        let c = &self.dev_compositor;
        let a = c.CreateSpringScalarAnimation()?;
        a.SetInitialValue(&IReference::from(dir * 34.0))?;
        a.SetFinalValue(&IReference::from(0.0f32))?;
        a.SetDampingRatio(0.80)?;
        a.SetPeriod(period(480_000, self.pace))?;
        self.anchor.StartAnimation(&HSTRING::from("slide"), &a)?;
        self.body.StopAnimation(&HSTRING::from("Opacity"))?;
        self.body.SetOpacity(0.25)?;
        self.fade_visual(&self.body, 1.0, 140, 0)
    }

    /// Subtle elastic hover anticipation pulse on the closed pill.
    pub fn set_hover_pulse(&mut self, on: bool) -> Result<()> {
        if on == self.hover_pulsed {
            return Ok(());
        }
        self.hover_pulsed = on;
        let c = &self.dev_compositor;
        self.island.SetCenterPoint(Vector3 { x: self.shape_size.x / 2.0, y: self.shape_size.y / 2.0, z: 0.0 })?;
        let target = if on {
            Vector3 { x: 1.035, y: 1.035, z: 1.0 }
        } else {
            Vector3 { x: 1.0, y: 1.0, z: 1.0 }
        };
        self.island.StartAnimation(&HSTRING::from("Scale"), &spring3_with(c, 0.72, 480_000, self.pace, target)?)
    }

    /// Shows animated equaliser bars at `(x, y)` (physical px, island-relative),
    /// `h` tall, in `color`; `None` hides and stops them.
    pub fn set_bars(&mut self, place: Option<(f32, f32, f32, f32, Rgba)>) -> Result<()> {
        const DURATIONS_MS: [i64; 4] = [820, 640, 960, 720];
        let Some((x, y, h, scale, col)) = place else {
            if self.bars_on {
                for b in &self.bar_sprites {
                    b.StopAnimation(&HSTRING::from("Scale.Y"))?;
                }
                self.bars.SetIsVisible(false)?;
                self.bars_on = false;
                self.bar_place = None;
            }
            return Ok(());
        };
        let c = &self.dev_compositor;
        let geom = (x, y, h, scale);
        let brush_created = match &mut self.bar_brush {
            Some((c_prev, brush)) => {
                if *c_prev != col {
                    brush.SetColor(color(col))?;
                    *c_prev = col;
                }
                false
            }
            None => {
                let brush = c.CreateColorBrushWithColor(color(col))?;
                self.bar_brush = Some((col, brush));
                true
            }
        };
        if self.bars_on && self.bar_place == Some(geom) && !brush_created {
            return Ok(());
        }
        let shared = self.bar_brush.as_ref().map(|(_, b)| b.clone()).unwrap();
        while self.bar_sprites.len() < DURATIONS_MS.len() {
            let b = c.CreateSpriteVisual()?;
            b.SetBrush(&shared)?;
            self.bars.Children()?.InsertAtTop(&b)?;
            self.bar_sprites.push(b);
        }
        let (w, gap) = (3.0 * scale, 2.5 * scale);
        self.bars.SetOffset(Vector3 { x, y, z: 0.0 })?;
        for (i, b) in self.bar_sprites.iter().enumerate() {
            if brush_created {
                b.SetBrush(&shared)?;
            }
            b.SetSize(Vector2 { x: w, y: h })?;
            b.SetOffset(Vector3 { x: i as f32 * (w + gap), y: 0.0, z: 0.0 })?;
            b.SetCenterPoint(Vector3 { x: w / 2.0, y: h / 2.0, z: 0.0 })?;
            if !self.bars_on {
                let a = c.CreateScalarKeyFrameAnimation()?;
                a.InsertKeyFrame(0.0, 0.3)?;
                a.InsertKeyFrame(0.5, 1.0)?;
                a.InsertKeyFrame(1.0, 0.3)?;
                a.SetDuration(TimeSpan { duration: DURATIONS_MS[i] * 10_000 })?;
                a.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
                b.StartAnimation(&HSTRING::from("Scale.Y"), &a)?;
            }
        }
        self.bars.SetIsVisible(true)?;
        self.bars_on = true;
        self.bar_place = Some(geom);
        Ok(())
    }

    /// Resizes the content drawing surface (physical pixels) and the visual showing it.
    /// Reuses the existing surface in-place via `Resize` when possible.
    pub fn resize_content(&mut self, dev: &RenderDevice, w: f32, h: f32) -> Result<()> {
        resize_surface(&self.dev_compositor, dev, &self.content, &mut self.surface, &mut self.surface_size, w, h)
    }

    /// Resizes the body drawing surface (physical pixels) and the visual showing it.
    pub fn resize_body(&mut self, dev: &RenderDevice, w: f32, h: f32) -> Result<()> {
        resize_surface(&self.dev_compositor, dev, &self.body, &mut self.body_surface, &mut self.body_surface_size, w, h)
    }

    pub fn content_surface(&self) -> &CompositionDrawingSurface {
        &self.surface
    }

    pub fn body_surface(&self) -> &CompositionDrawingSurface {
        &self.body_surface
    }
}

fn bind_surface(c: &Compositor, visual: &SpriteVisual, surface: &CompositionDrawingSurface) -> Result<()> {
    let brush = c.CreateSurfaceBrushWithSurface(surface)?;
    brush.SetStretch(CompositionStretch::None)?;
    brush.SetHorizontalAlignmentRatio(0.0)?;
    brush.SetVerticalAlignmentRatio(0.0)?;
    visual.SetBrush(&brush)
}

fn resize_surface(
    c: &Compositor,
    dev: &RenderDevice,
    visual: &SpriteVisual,
    surface: &mut CompositionDrawingSurface,
    size: &mut (u32, u32),
    w: f32,
    h: f32,
) -> Result<()> {
    let (wi, hi) = (w.max(1.0).ceil() as u32, h.max(1.0).ceil() as u32);
    if *size == (wi, hi) {
        return Ok(());
    }
    if surface.Resize(SizeInt32 { Width: wi as i32, Height: hi as i32 }).is_err() {
        *surface = dev.create_surface(wi as f32, hi as f32)?;
        bind_surface(c, visual, surface)?;
    }
    *size = (wi, hi);
    visual.SetSize(Vector2 { x: wi as f32, y: hi as f32 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{RectF, RectI};
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    const W: i32 = 420;
    const H: i32 = 60;

    /// Lets the compositor work for `ms`.
    fn wait(ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            unsafe {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The box around everything red in the window.
    fn red(at: RectI) -> Option<(i32, i32, i32, i32)> {
        let shot = crate::tools::capture::grab(at).unwrap();
        let mut b: Option<(i32, i32, i32, i32)> = None;
        for (k, p) in shot.px.chunks_exact(4).enumerate() {
            if p[2] > 200 && p[1] < 60 && p[0] < 60 {
                let (x, y) = (k as i32 % W, k as i32 / W);
                b = Some(b.map_or((x, y, x + 1, y + 1), |b| (b.0.min(x), b.1.min(y), b.2.max(x + 1), b.3.max(y + 1))));
            }
        }
        b
    }

    /// A small black window with nothing in it, in the corner of the screen.
    struct Stage {
        dev: RenderDevice,
        hwnd: HWND,
        at: RectI,
        _queue: windows::System::DispatcherQueueController,
    }

    impl Stage {
        fn new() -> (Stage, IslandVisual) {
            let _queue = crate::ui_thread().unwrap();
            let dev = RenderDevice::new().unwrap();
            let at = RectI { left: 40, top: 200, right: 40 + W, bottom: 200 + H };
            let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP;
            let hwnd =
                unsafe { CreateWindowExW(ex, w!("Static"), w!("PixelPerch test"), WS_POPUP, at.left, at.top, W, H, None, None, None, None).unwrap() };
            let mut v = IslandVisual::new(&dev, hwnd).unwrap();
            v.resize_content(&dev, W as f32, H as f32).unwrap();
            unsafe {
                SetWindowPos(hwnd, Some(HWND_TOPMOST), at.left, at.top, W, H, SWP_SHOWWINDOW | SWP_NOACTIVATE).unwrap();
            }
            (Stage { dev, hwnd, at, _queue }, v)
        }
    }

    impl Drop for Stage {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }

    fn solid(c: Rgba) -> Theme {
        Theme { backdrop: Backdrop::Solid, tint: c, ..Theme::default() }
    }

    const RED: Rgba = Rgba(255, 0, 0, 255);

    #[test]
    #[ignore = "shows a window and reads its pixels"]
    fn live_highlight_is_where_it_was_put() {
        let (stage, mut v) = Stage::new();
        v.set_theme(&solid(Rgba(0, 0, 0, 255))).unwrap();
        v.set_shape(Vector2 { x: W as f32, y: H as f32 }, Vector2 { x: 0.0, y: 0.0 }, 0.0, None, 0.0, false).unwrap();
        let mut show = |r: Option<(f32, f32, f32)>, ms: u64| {
            v.set_highlight(r.map(|(x, y, side)| RectF { x, y, w: side, h: side }), 8.0, RED).unwrap();
            wait(ms);
        };
        let mut wrong = Vec::new();
        // On one button, on to the next, off it for a moment, on a third.
        for (rest, gap) in [(0, 0), (0, 30), (0, 125), (130, 0), (130, 30), (130, 125), (400, 0), (400, 125)] {
            show(Some((20.0, 4.0, 48.0)), 300);
            show(Some((100.0, 4.0, 48.0)), rest);
            show(None, gap);
            show(Some((170.0, 12.0, 34.0)), 450);
            let seen = red(stage.at);
            if seen != Some((170, 12, 204, 46)) {
                wrong.push((rest, gap, seen));
            }
            show(None, 150);
        }
        assert!(wrong.is_empty(), "(rested, gap, seen): {wrong:?}");
    }

    /// The pointer going along the dock a hundred times at each speed. Takes
    /// six minutes.
    #[test]
    #[ignore = "shows a window and reads its pixels"]
    fn live_highlight_follows_the_pointer_at_every_speed() {
        let (stage, mut v) = Stage::new();
        v.set_theme(&solid(Rgba(0, 0, 0, 255))).unwrap();
        v.set_shape(Vector2 { x: W as f32, y: H as f32 }, Vector2 { x: 0.0, y: 0.0 }, 0.0, None, 0.0, false).unwrap();
        // Xorshift: the same moves every time.
        let mut seed = 0x2545_F491u32;
        let mut pick = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        let mut wrong = Vec::new();
        // How long it stays on a button, or between two (ms).
        let speeds = [("fast", 0, 60, 12), ("medium", 60, 190, 6), ("slow", 250, 650, 3)];
        for (speed, least, more, steps) in speeds.iter().flat_map(|s| std::iter::repeat_n(*s, 100)) {
            let mut last = None;
            for _ in 0..2 + pick(steps) {
                last = (pick(4) > 0).then(|| {
                    let (k, side) = (pick(8) as i32, if pick(2) == 0 { 34 } else { 48 });
                    (10 + k * 50, (H - side) / 2, side)
                });
                v.set_highlight(last.map(|(x, y, s)| RectF { x: x as f32, y: y as f32, w: s as f32, h: s as f32 }), 8.0, RED).unwrap();
                wait(u64::from(least + pick(more)));
            }
            wait(500);
            let seen = red(stage.at);
            if seen != last.map(|(x, y, s)| (x, y, x + s, y + s)) {
                wrong.push((speed, last, seen));
            }
        }
        assert!(wrong.is_empty(), "(speed, wanted, seen): {wrong:?}");
    }

    /// Put somewhere, then sprung on from there at once (the island opening
    /// from its slim line): it never starts from anywhere else.
    #[test]
    #[ignore = "shows a window and reads its pixels"]
    fn live_a_spring_starts_where_the_shape_was_put() {
        let (stage, mut v) = Stage::new();
        v.set_theme(&solid(RED)).unwrap();
        let mut wrong = Vec::new();
        for settled in [true, false] {
            v.set_shape(Vector2 { x: 60.0, y: 20.0 }, Vector2 { x: 300.0, y: 30.0 }, 0.0, None, 0.0, false).unwrap();
            wait(if settled { 300 } else { 0 });
            v.set_shape(Vector2 { x: 80.0, y: 10.0 }, Vector2 { x: 200.0, y: 40.0 }, 0.0, None, 0.0, false).unwrap();
            v.set_shape(Vector2 { x: 200.0, y: 50.0 }, Vector2 { x: 100.0, y: 5.0 }, 0.0, None, 0.0, true).unwrap();
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(400) {
                // It goes from 200 to 100, overshooting a little. Until the next
                // frame (60 Hz) the screen may still show what was there.
                let before = settled && start.elapsed() < Duration::from_millis(17);
                if let Some(seen) = red(stage.at).filter(|s| (s.0 < 85 || s.0 > 201) && !(before && s.0 == 300)) {
                    wrong.push((settled, start.elapsed().as_millis(), seen));
                }
                wait(4);
            }
            wait(600);
        }
        assert!(wrong.is_empty(), "(settled, ms, seen): {wrong:?}");
    }

    #[test]
    #[ignore = "shows a window and reads its pixels"]
    fn live_shape_is_where_it_was_put() {
        let (stage, mut v) = Stage::new();
        v.set_theme(&solid(RED)).unwrap();
        let mut shape = |x: f32, y: f32, w: f32, h: f32, animate: bool, ms: u64| {
            v.set_shape(Vector2 { x: w, y: h }, Vector2 { x, y }, 0.0, None, 0.0, animate).unwrap();
            wait(ms);
        };
        let mut wrong = Vec::new();
        for gap in [0, 30, 125, 300, 600] {
            shape(20.0, 4.0, 100.0, 40.0, false, 100);
            shape(120.0, 4.0, 140.0, 40.0, true, gap);
            shape(200.0, 14.0, 90.0, 36.0, false, 450);
            let seen = red(stage.at);
            if seen != Some((200, 14, 290, 50)) {
                wrong.push((gap, seen));
            }
            // To the very place a spring is heading for.
            shape(60.0, 8.0, 120.0, 30.0, true, gap);
            shape(60.0, 8.0, 120.0, 30.0, false, 450);
            let seen = red(stage.at);
            if seen != Some((60, 8, 180, 38)) {
                wrong.push((gap, seen));
            }
        }
        assert!(wrong.is_empty(), "(gap, seen): {wrong:?}");
    }

    /// The running app's island, opened by putting the pointer on it for a
    /// moment (it goes back after): it grows where it is, never first moving
    /// aside. Prints edges only.
    #[test]
    #[ignore = "moves the pointer onto the running app's island"]
    fn live_the_running_island_opens_where_it_is() {
        use windows::Win32::Foundation::{POINT, RECT};
        let hwnd = unsafe { FindWindowW(crate::window::overlay::CLASS_NAME, None) }.expect("PixelPerch is running");
        let mut r = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut r).unwrap() };
        let at = RectI { left: r.left - 40, top: r.top, right: r.right + 40, bottom: r.top + 70 };
        // The island against the wallpaper: brighter than black.
        let edges = || {
            let shot = crate::tools::capture::grab(at).unwrap();
            let w = at.width() as usize;
            let mut cols = (0..w).filter(|x| (0..70usize).any(|y| {
                let p = &shot.px[(y * w + x) * 4..][..4];
                p[0].max(p[1]).max(p[2]) > 14
            }));
            let left = cols.next();
            (left, cols.last().or(left))
        };
        let mut was = POINT::default();
        unsafe { GetCursorPos(&mut was).unwrap() };
        let before = edges();
        let centre = ((r.left + r.right) / 2, r.top + 12);
        unsafe { SetCursorPos(centre.0, centre.1).unwrap() };
        let start = Instant::now();
        let mut seen = Vec::new();
        while start.elapsed() < Duration::from_millis(500) {
            seen.push((start.elapsed().as_millis(), edges()));
        }
        unsafe { SetCursorPos(was.x, was.y).unwrap() };
        println!("closed: {before:?}");
        let (Some(l0), Some(r0)) = before else { panic!("no island seen") };
        let mut jumped = Vec::new();
        for (ms, e) in &seen {
            if let (Some(l), Some(rt)) = e {
                if *rt + 6 < r0 || *l > l0 + 6 {
                    jumped.push((*ms, *l, *rt));
                }
            }
        }
        println!("frames: {}, last: {:?}, aside: {jumped:?}", seen.len(), seen.last());
        assert!(jumped.is_empty(), "moved aside: (ms, left, right) {jumped:?}");
    }
}
