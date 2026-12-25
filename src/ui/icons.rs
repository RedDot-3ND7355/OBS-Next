//! Vector icons painted with egui shapes on a 16×16 grid.
//!
//! Painting our own icons keeps them crisp at any DPI and avoids depending on
//! which emoji glyphs happen to exist in the active font.

use egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Plus,
    More,
    MoreVertical,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    Eye,
    EyeOff,
    Lock,
    Unlock,
    Trash,
    Duplicate,
    ArrowUp,
    ArrowDown,
    Refresh,
    Gear,
    Speaker,
    SpeakerMuted,
    Mic,
    MicMuted,
    Monitor,
    Window,
    Camera,
    Globe,
    Image,
    Bell,
    Broadcast,
    Record,
    Stop,
    Home,
    Help,
    Info,
    Sliders,
    Transition,
    Close,
    Check,
    Folder,
    Layers,
    Layout,
    User,
    Waveform,
    WinMinimize,
    WinMaximize,
    WinRestore,
    Headphones,
    Gamepad,
    Chat,
    Clock,
    Music,
}

struct Pen<'a> {
    painter: &'a Painter,
    origin: Pos2,
    u: f32,
    stroke: Stroke,
    color: Color32,
}

impl Pen<'_> {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.u
    }

    fn pts(&self, pts: &[(f32, f32)]) -> Vec<Pos2> {
        pts.iter().map(|&(x, y)| self.p(x, y)).collect()
    }

    fn line(&self, pts: &[(f32, f32)]) {
        self.painter.add(Shape::line(self.pts(pts), self.stroke));
    }

    fn thick(&self, pts: &[(f32, f32)], width_mul: f32) {
        let stroke = Stroke::new(self.stroke.width * width_mul, self.color);
        self.painter.add(Shape::line(self.pts(pts), stroke));
    }

    fn closed(&self, pts: &[(f32, f32)]) {
        self.painter
            .add(Shape::closed_line(self.pts(pts), self.stroke));
    }

    fn dot(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_filled(self.p(x, y), r * self.u, self.color);
    }

    fn circle(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_stroke(self.p(x, y), r * self.u, self.stroke);
    }

    /// Arc in screen space (y grows downward), angles in radians.
    fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
        let n = 24;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / n as f32;
                self.p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        self.painter.add(Shape::line(pts, self.stroke));
    }

    fn ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32) {
        let n = 32;
        let pts: Vec<Pos2> = (0..n)
            .map(|i| {
                let a = 2.0 * PI * i as f32 / n as f32;
                self.p(cx + rx * a.cos(), cy + ry * a.sin())
            })
            .collect();
        self.painter.add(Shape::closed_line(pts, self.stroke));
    }

    fn rrect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.p(x0, y0), self.p(x1, y1));
        self.painter
            .rect_stroke(rect, r * self.u, self.stroke, StrokeKind::Middle);
    }

    fn fill_rrect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.p(x0, y0), self.p(x1, y1));
        self.painter.rect_filled(rect, r * self.u, self.color);
    }

    fn quad(&self, a: (f32, f32), c: (f32, f32), b: (f32, f32)) -> Vec<Pos2> {
        let n = 16;
        (0..=n)
            .map(|i| {
                let t = i as f32 / n as f32;
                let mt = 1.0 - t;
                let x = mt * mt * a.0 + 2.0 * mt * t * c.0 + t * t * b.0;
                let y = mt * mt * a.1 + 2.0 * mt * t * c.1 + t * t * b.1;
                self.p(x, y)
            })
            .collect()
    }

    fn eye(&self) {
        let mut outline = self.quad((1.5, 8.0), (8.0, 1.6), (14.5, 8.0));
        outline.extend(self.quad((14.5, 8.0), (8.0, 14.4), (1.5, 8.0)));
        self.painter.add(Shape::closed_line(outline, self.stroke));
        self.circle(8.0, 8.0, 2.2);
    }

    fn slash(&self) {
        self.line(&[(2.5, 2.5), (13.5, 13.5)]);
    }
}

/// Paint `icon` centered in `rect` (square area is used).
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let u = s / 16.0;
    let pen = Pen {
        painter,
        origin: rect.center() - vec2(8.0, 8.0) * u,
        u,
        stroke: Stroke::new((1.5 * u).max(1.1), color),
        color,
    };

    match icon {
        Icon::Plus => {
            pen.line(&[(8.0, 2.5), (8.0, 13.5)]);
            pen.line(&[(2.5, 8.0), (13.5, 8.0)]);
        }
        Icon::More => {
            for x in [3.0, 8.0, 13.0] {
                pen.dot(x, 8.0, 1.4);
            }
        }
        Icon::MoreVertical => {
            for y in [3.0, 8.0, 13.0] {
                pen.dot(8.0, y, 1.4);
            }
        }
        Icon::ChevronDown => pen.line(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)]),
        Icon::ChevronLeft => pen.line(&[(10.0, 3.0), (5.0, 8.0), (10.0, 13.0)]),
        Icon::ChevronRight => pen.line(&[(6.0, 3.0), (11.0, 8.0), (6.0, 13.0)]),
        Icon::Eye => pen.eye(),
        Icon::EyeOff => {
            pen.eye();
            pen.slash();
        }
        Icon::Lock => {
            pen.rrect(3.5, 7.5, 12.5, 14.0, 1.5);
            pen.arc(8.0, 7.5, 3.0, PI, 2.0 * PI);
        }
        Icon::Unlock => {
            pen.rrect(3.5, 7.5, 12.5, 14.0, 1.5);
            pen.arc(8.0, 5.0, 3.0, PI, 2.0 * PI);
            pen.line(&[(5.0, 5.0), (5.0, 7.5)]);
        }
        Icon::Trash => {
            pen.line(&[(2.5, 4.5), (13.5, 4.5)]);
            pen.line(&[(6.0, 4.5), (6.0, 2.5), (10.0, 2.5), (10.0, 4.5)]);
            pen.line(&[(4.0, 4.5), (4.8, 14.0), (11.2, 14.0), (12.0, 4.5)]);
            pen.line(&[(6.8, 7.0), (6.8, 11.5)]);
            pen.line(&[(9.2, 7.0), (9.2, 11.5)]);
        }
        Icon::Duplicate => {
            pen.rrect(5.5, 5.5, 14.0, 14.0, 1.5);
            pen.line(&[
                (10.5, 5.5),
                (10.5, 2.0),
                (2.0, 2.0),
                (2.0, 10.5),
                (5.5, 10.5),
            ]);
        }
        Icon::ArrowUp => {
            pen.line(&[(8.0, 13.5), (8.0, 2.5)]);
            pen.line(&[(3.5, 7.0), (8.0, 2.5), (12.5, 7.0)]);
        }
        Icon::ArrowDown => {
            pen.line(&[(8.0, 2.5), (8.0, 13.5)]);
            pen.line(&[(3.5, 9.0), (8.0, 13.5), (12.5, 9.0)]);
        }
        Icon::Refresh => {
            let a0 = -PI * 0.25;
            pen.arc(8.0, 8.0, 5.5, a0, PI * 1.45);
            let (ex, ey) = (8.0 + 5.5 * a0.cos(), 8.0 + 5.5 * a0.sin());
            pen.line(&[(ex - 3.4, ey - 0.4), (ex, ey), (ex + 0.4, ey - 3.4)]);
        }
        Icon::Gear => {
            pen.circle(8.0, 8.0, 2.3);
            pen.circle(8.0, 8.0, 4.8);
            for k in 0..8 {
                let a = k as f32 * PI / 4.0;
                let (c, s) = (a.cos(), a.sin());
                pen.thick(
                    &[
                        (8.0 + c * 4.8, 8.0 + s * 4.8),
                        (8.0 + c * 6.7, 8.0 + s * 6.7),
                    ],
                    1.6,
                );
            }
        }
        Icon::Speaker | Icon::SpeakerMuted => {
            pen.closed(&[
                (2.0, 6.0),
                (5.0, 6.0),
                (8.5, 3.0),
                (8.5, 13.0),
                (5.0, 10.0),
                (2.0, 10.0),
            ]);
            if icon == Icon::SpeakerMuted {
                pen.line(&[(11.0, 6.0), (15.0, 10.0)]);
                pen.line(&[(15.0, 6.0), (11.0, 10.0)]);
            } else {
                pen.arc(8.5, 8.0, 3.0, -PI / 4.0, PI / 4.0);
                pen.arc(8.5, 8.0, 5.8, -PI / 3.5, PI / 3.5);
            }
        }
        Icon::Mic | Icon::MicMuted => {
            pen.rrect(5.75, 1.5, 10.25, 10.0, 2.25);
            pen.arc(8.0, 7.5, 4.5, 0.0, PI);
            pen.line(&[(8.0, 12.0), (8.0, 14.5)]);
            pen.line(&[(5.5, 14.5), (10.5, 14.5)]);
            if icon == Icon::MicMuted {
                pen.slash();
            }
        }
        Icon::Monitor => {
            pen.rrect(1.5, 2.5, 14.5, 11.0, 1.5);
            pen.line(&[(8.0, 11.0), (8.0, 13.5)]);
            pen.line(&[(5.0, 13.5), (11.0, 13.5)]);
        }
        Icon::Window => {
            pen.rrect(1.5, 2.5, 14.5, 13.5, 1.5);
            pen.line(&[(1.5, 5.5), (14.5, 5.5)]);
            pen.dot(3.6, 4.0, 0.6);
            pen.dot(5.4, 4.0, 0.6);
        }
        Icon::Camera => {
            pen.rrect(1.5, 4.5, 10.5, 11.5, 1.5);
            pen.closed(&[(10.5, 7.0), (14.5, 4.8), (14.5, 11.2), (10.5, 9.0)]);
        }
        Icon::Globe => {
            pen.circle(8.0, 8.0, 6.0);
            pen.ellipse(8.0, 8.0, 2.6, 6.0);
            pen.line(&[(2.0, 8.0), (14.0, 8.0)]);
        }
        Icon::Image => {
            pen.rrect(1.5, 2.5, 14.5, 13.5, 1.5);
            pen.line(&[
                (2.5, 12.0),
                (6.0, 8.0),
                (9.0, 11.0),
                (11.0, 9.0),
                (13.5, 11.5),
            ]);
            pen.circle(11.0, 5.8, 1.3);
        }
        Icon::Bell => {
            pen.line(&[(4.5, 11.0), (4.5, 7.0)]);
            pen.arc(8.0, 7.0, 3.5, PI, 2.0 * PI);
            pen.line(&[(11.5, 7.0), (11.5, 11.0)]);
            pen.line(&[(2.5, 11.5), (13.5, 11.5)]);
            pen.arc(8.0, 12.5, 1.6, 0.0, PI);
        }
        Icon::Broadcast => {
            pen.dot(8.0, 8.0, 1.8);
            pen.arc(8.0, 8.0, 4.0, PI * 0.75, PI * 1.25);
            pen.arc(8.0, 8.0, 4.0, -PI * 0.25, PI * 0.25);
            pen.arc(8.0, 8.0, 6.8, PI * 0.72, PI * 1.28);
            pen.arc(8.0, 8.0, 6.8, -PI * 0.28, PI * 0.28);
        }
        Icon::Record => pen.dot(8.0, 8.0, 4.5),
        Icon::Stop => pen.fill_rrect(4.0, 4.0, 12.0, 12.0, 1.5),
        Icon::Home => {
            pen.line(&[(2.0, 8.0), (8.0, 2.5), (14.0, 8.0)]);
            pen.line(&[(3.8, 6.6), (3.8, 13.5), (12.2, 13.5), (12.2, 6.6)]);
            pen.line(&[(6.8, 13.5), (6.8, 10.0), (9.2, 10.0), (9.2, 13.5)]);
        }
        Icon::Help => {
            pen.circle(8.0, 8.0, 6.5);
            pen.arc(8.0, 6.3, 2.0, PI, PI * 2.5);
            pen.line(&[(8.0, 8.3), (8.0, 9.6)]);
            pen.dot(8.0, 11.7, 0.9);
        }
        Icon::Info => {
            pen.circle(8.0, 8.0, 6.5);
            pen.line(&[(8.0, 7.2), (8.0, 11.5)]);
            pen.dot(8.0, 4.9, 0.9);
        }
        Icon::Sliders => {
            pen.line(&[(2.0, 5.0), (14.0, 5.0)]);
            pen.line(&[(2.0, 11.0), (14.0, 11.0)]);
            pen.dot(6.0, 5.0, 2.0);
            pen.dot(10.5, 11.0, 2.0);
        }
        Icon::Transition => {
            pen.line(&[(2.0, 8.0), (13.0, 8.0)]);
            pen.line(&[(9.0, 4.0), (13.0, 8.0), (9.0, 12.0)]);
        }
        Icon::Close => {
            pen.line(&[(4.0, 4.0), (12.0, 12.0)]);
            pen.line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
        Icon::Check => pen.line(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)]),
        Icon::Folder => pen.closed(&[
            (1.5, 3.5),
            (6.0, 3.5),
            (7.5, 5.2),
            (14.5, 5.2),
            (14.5, 13.0),
            (1.5, 13.0),
        ]),
        Icon::Layers => {
            pen.closed(&[(8.0, 2.0), (14.5, 5.5), (8.0, 9.0), (1.5, 5.5)]);
            pen.line(&[(1.5, 8.5), (8.0, 12.0), (14.5, 8.5)]);
            pen.line(&[(1.5, 11.0), (8.0, 14.5), (14.5, 11.0)]);
        }
        Icon::Layout => {
            pen.rrect(1.5, 2.5, 14.5, 13.5, 1.5);
            pen.line(&[(6.0, 2.5), (6.0, 13.5)]);
            pen.line(&[(6.0, 8.0), (14.5, 8.0)]);
        }
        Icon::User => {
            pen.circle(8.0, 5.5, 3.0);
            pen.arc(8.0, 15.0, 6.0, PI * 1.1, PI * 1.9);
        }
        Icon::WinMinimize => pen.line(&[(3.0, 8.5), (13.0, 8.5)]),
        Icon::WinMaximize => pen.rrect(3.0, 3.0, 13.0, 13.0, 1.0),
        Icon::Gamepad => {
            pen.rrect(1.5, 4.5, 14.5, 12.0, 3.5);
            pen.line(&[(5.0, 6.8), (5.0, 9.8)]);
            pen.line(&[(3.5, 8.3), (6.5, 8.3)]);
            pen.dot(10.6, 7.4, 0.8);
            pen.dot(12.2, 9.2, 0.8);
        }
        Icon::Chat => {
            pen.rrect(1.8, 2.5, 14.2, 11.0, 2.8);
            pen.line(&[(4.5, 11.0), (4.0, 14.0), (7.5, 11.0)]);
            pen.line(&[(4.8, 5.6), (11.2, 5.6)]);
            pen.line(&[(4.8, 8.0), (9.2, 8.0)]);
        }
        Icon::Clock => {
            pen.circle(8.0, 8.5, 6.0);
            pen.line(&[(8.0, 5.0), (8.0, 8.5), (10.5, 10.0)]);
        }
        Icon::Music => {
            pen.line(&[(6.0, 12.0), (6.0, 3.5), (13.5, 2.0), (13.5, 10.5)]);
            pen.circle(4.3, 12.2, 1.9);
            pen.circle(11.8, 10.7, 1.9);
        }
        Icon::Headphones => {
            pen.arc(8.0, 9.0, 5.5, PI, 2.0 * PI);
            pen.fill_rrect(1.8, 8.5, 5.0, 14.0, 1.2);
            pen.fill_rrect(11.0, 8.5, 14.2, 14.0, 1.2);
        }
        Icon::WinRestore => {
            pen.rrect(3.0, 5.5, 10.5, 13.0, 1.0);
            pen.line(&[
                (5.5, 5.5),
                (5.5, 3.0),
                (13.0, 3.0),
                (13.0, 10.5),
                (10.5, 10.5),
            ]);
        }
        Icon::Waveform => {
            for (i, h) in [3.0f32, 6.0, 9.5, 5.0, 7.5, 2.5].iter().enumerate() {
                let x = 2.5 + i as f32 * 2.2;
                pen.line(&[(x, 8.0 - h / 2.0), (x, 8.0 + h / 2.0)]);
            }
        }
    }
}

/// The OBS Next brand mark: a cyan-to-blue rounded tile with an "N" stroke.
/// `bg` is the color behind the logo (used to round off the tile corners).
pub fn paint_logo(painter: &Painter, rect: Rect, _bg: Color32) {
    paint_logo_glitch(painter, rect, 1.0, 0.0);
}

/// The OBS Next mark: a white N split into violet and cyan, two slices torn
/// sideways, a few scan streaks and the red live pixel (designed on a 64-unit
/// grid). `settle` 1 is the logo at rest; below that (the splash) the
/// split is wider and the slices jitter with `time` (seconds). Under 20 px
/// only the colour split is drawn, so it still reads as an N.
pub fn paint_logo_glitch(painter: &Painter, rect: Rect, settle: f32, time: f32) {
    use super::theme::{ACCENT, REC, TEXT, VIOLET};
    let s = rect.width().min(rect.height());
    let u = s / 64.0;
    let o = rect.center() - vec2(32.0, 32.0) * u;
    let p = |x: f32, y: f32| o + vec2(x, y) * u;
    let wild = (1.0 - settle.clamp(0.0, 1.0)).powi(2);
    // The N as three convex pieces (stems and the diagonal), shifted by dx.
    let n = |painter: &Painter, dx: f32, color: Color32| {
        for pts in [
            [(14.0, 12.0), (24.0, 12.0), (24.0, 52.0), (14.0, 52.0)],
            [(40.0, 12.0), (50.0, 12.0), (50.0, 52.0), (40.0, 52.0)],
            [(14.0, 12.0), (25.0, 12.0), (50.0, 52.0), (39.0, 52.0)],
        ] {
            let pts = pts.iter().map(|&(x, y)| p(x + dx, y)).collect();
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
    };
    let jitter = |k: f32| (time * 37.0 + k * 2.3).sin() * wild;
    let split = 2.8 + 5.0 * wild + 1.5 * jitter(1.0);
    let layers = |painter: &Painter, shift: f32| {
        n(painter, shift - split, VIOLET);
        n(painter, shift + split, ACCENT);
        n(painter, shift, TEXT);
    };
    if s < 20.0 {
        n(painter, -3.0, VIOLET);
        n(painter, 3.0, ACCENT);
        n(painter, 0.0, TEXT);
        return;
    }
    // Horizontal bands of the drawing; two are torn sideways.
    let band = |y0: f32, y1: f32| {
        Rect::from_min_max(
            pos2(rect.left() - s, p(0.0, y0).y),
            pos2(rect.right() + s, p(0.0, y1).y),
        )
    };
    let tear_a = 4.0 + 6.0 * jitter(2.0);
    let tear_b = -3.5 - 6.0 * jitter(3.0);
    for (y0, y1, shift) in [
        (-8.0, 20.3, 0.0),
        (20.0, 25.0, tear_a),
        (24.7, 37.3, 0.0),
        (37.0, 41.0, tear_b),
        (40.7, 72.0, 0.0),
    ] {
        layers(&painter.with_clip_rect(band(y0, y1)), shift);
    }
    let bar = |x: f32, y: f32, w: f32, h: f32, c: Color32| {
        painter.rect_filled(Rect::from_min_size(p(x, y), vec2(w, h) * u), 0.0, c);
    };
    bar(51.0 + tear_a - 4.0, 21.2, 9.0, 1.8, ACCENT);
    bar(55.0 + tear_a - 4.0, 23.6, 4.0, 1.2, TEXT);
    bar(4.0 + tear_b + 3.5, 38.0, 8.0, 1.8, VIOLET);
    bar(6.0 + tear_b + 3.5, 40.2, 3.5, 1.0, TEXT);
    bar(27.0, 7.5, 6.0, 1.4, ACCENT);
    bar(53.0, 8.0, 5.0, 5.0, REC);
}
