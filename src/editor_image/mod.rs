//! Non-destructive screenshot editor model (pure Rust, no platform code).
//!
//! Coordinate spaces:
//! - The document stores the base image size plus an optional crop rectangle
//!   in base-image pixels.
//! - Vector objects live in *document space*: the cropped image after flip
//!   and rotation, before resize scaling and padding. The UI canvas can map
//!   pointer positions into this space with [`EditorDocument::output_dimensions`]
//!   and the current scale/padding.
//! - [`EditorDocument::render`] applies, in order: crop, flip, rotate,
//!   objects (in insertion order, blur/pixelate included), nearest-neighbour
//!   resize scale, then padding/frame.
//!
//! Every mutation records an undo snapshot (capped), so undo/redo restores
//! crop, transform, scale, padding, and objects together.

#[cfg(windows)]
pub mod windows_ui;

use crate::geometry::Rect;
use crate::image_buffer::ImageBuffer;

const HISTORY_LIMIT: usize = 100;

// ---------------------------------------------------------------------------
// Basic value types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 255)
    }
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const RED: Self = Self::rgb(220, 38, 38);
    pub const YELLOW: Self = Self::rgb(250, 204, 21);
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);

    pub fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Axis-aligned rectangle in document-space pixels (float for smooth drags).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
        .normalized()
    }

    pub fn from_corners(a: Point, b: Point) -> Self {
        Self::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }

    pub fn normalized(self) -> Self {
        let (x, width) = if self.width < 0.0 {
            (self.x + self.width, -self.width)
        } else {
            (self.x, self.width)
        };
        let (y, height) = if self.height < 0.0 {
            (self.y + self.height, -self.height)
        } else {
            (self.y, self.height)
        };
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }
    pub fn bottom(self) -> f32 {
        self.y + self.height
    }
    pub fn center(self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
    pub fn contains(self, p: Point, tolerance: f32) -> bool {
        p.x >= self.x - tolerance
            && p.x <= self.right() + tolerance
            && p.y >= self.y - tolerance
            && p.y <= self.bottom() + tolerance
    }
    pub fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }
    pub fn expanded(self, amount: f32) -> Self {
        Self {
            x: self.x - amount,
            y: self.y - amount,
            width: self.width + amount * 2.0,
            height: self.height + amount * 2.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Rotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl Rotation {
    pub fn rotated_cw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg90,
            Self::Deg90 => Self::Deg180,
            Self::Deg180 => Self::Deg270,
            Self::Deg270 => Self::Deg0,
        }
    }
    pub fn rotated_ccw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg270,
            Self::Deg270 => Self::Deg180,
            Self::Deg180 => Self::Deg90,
            Self::Deg90 => Self::Deg0,
        }
    }
    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::Deg90 | Self::Deg270)
    }
    /// The opposite quarter turn: 90 <-> 270, 0 and 180 unchanged.
    /// Mirroring the document conjugates its rotation to this.
    pub fn negated(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg0,
            Self::Deg90 => Self::Deg270,
            Self::Deg180 => Self::Deg180,
            Self::Deg270 => Self::Deg90,
        }
    }
}

/// Padding around the scaled image, with an optional frame border drawn on
/// the outer edge of the padded canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Padding {
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub left: u32,
    pub background: Color,
    pub frame_width: u32,
    pub frame_color: Color,
}

impl Default for Padding {
    fn default() -> Self {
        Self {
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            background: Color::WHITE,
            frame_width: 0,
            frame_color: Color::BLACK,
        }
    }
}

impl Padding {
    pub fn uniform(amount: u32, background: Color) -> Self {
        Self {
            top: amount,
            right: amount,
            bottom: amount,
            left: amount,
            background,
            ..Self::default()
        }
    }
    pub fn with_frame(mut self, width: u32, color: Color) -> Self {
        self.frame_width = width;
        self.frame_color = color;
        self
    }
}

// ---------------------------------------------------------------------------
// Vector objects
// ---------------------------------------------------------------------------

pub type ObjectId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontFamily {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl FontFamily {
    pub const ALL: [Self; 3] = [Self::Sans, Self::Serif, Self::Mono];
    pub fn label(self) -> &'static str {
        match self {
            Self::Sans => "Segoe UI",
            Self::Serif => "Georgia",
            Self::Mono => "Consolas",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Gaya teks lengkap RC10: font, bold/italic/underline,
/// perataan, garis tepi, bayangan, radius+padding latar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub family: FontFamily,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub align: TextAlign,
    pub stroke: Option<Color>,
    pub shadow: bool,
    pub bg_radius: f32,
    pub bg_padding: f32,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            family: FontFamily::Sans,
            bold: false,
            italic: false,
            underline: false,
            align: TextAlign::Left,
            stroke: None,
            shadow: false,
            bg_radius: 6.0,
            bg_padding: 8.0,
        }
    }
}

/// Permintaan rasterisasi satu baris teks (tanpa `\n`).
/// `font_size` adalah tinggi em dalam piksel dokumen, sama
/// seperti ukuran font preview.
#[derive(Debug, Clone, Copy)]
pub struct TextRasterRequest<'a> {
    pub text: &'a str,
    pub font_size: f32,
    pub family: FontFamily,
    pub bold: bool,
    pub italic: bool,
}

/// Mask coverage teks anti-alias: satu byte alpha per piksel,
/// baris-mayor dari kiri-atas. Warna diterapkan saat komposit,
/// sehingga mask yang sama dipakai untuk bayangan, stroke, dan
/// isi. `origin` adalah offset titik jangkar teks (kiri-atas
/// kotak em) dari kiri-atas mask; `advance` lebar maju baris
/// dalam piksel dokumen untuk perataan dan garis bawah.
#[derive(Debug, Clone, PartialEq)]
pub struct TextMask {
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
    pub origin: Point,
    pub advance: f32,
}

/// Rasterizer teks platform. Harus aman dipanggil dari thread
/// worker (render ekspor berjalan di latar). Mengembalikan
/// `None` bila font/platform gagal; pemanggil memakai fallback
/// vektor anti-alias bawaan.
pub type TextRasterizer = fn(&TextRasterRequest<'_>) -> Option<TextMask>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampKind {
    Check,
    Cross,
    Star,
    Exclaim,
    Callout,
}

impl StampKind {
    pub const ALL: [Self; 5] = [
        Self::Check,
        Self::Cross,
        Self::Star,
        Self::Exclaim,
        Self::Callout,
    ];
    pub fn label_lang(self, language: &str) -> &'static str {
        match (self, language == "en") {
            (Self::Check, false) => "Centang",
            (Self::Check, true) => "Check",
            (Self::Cross, false) => "Silang",
            (Self::Cross, true) => "Cross",
            (Self::Star, false) => "Bintang",
            (Self::Star, true) => "Star",
            (Self::Exclaim, false) => "Tanda Seru",
            (Self::Exclaim, true) => "Exclamation",
            (Self::Callout, false) => "Callout",
            (Self::Callout, true) => "Callout",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Line {
        from: Point,
        to: Point,
    },
    Arrow {
        from: Point,
        to: Point,
    },
    Rectangle {
        rect: RectF,
        filled: bool,
    },
    Ellipse {
        rect: RectF,
        filled: bool,
    },
    Pen {
        points: Vec<Point>,
    },
    Highlighter {
        points: Vec<Point>,
    },
    Text {
        position: Point,
        text: String,
        font_size: f32,
        background: Option<Color>,
        style: TextStyle,
    },
    Stamp {
        center: Point,
        radius: f32,
        kind: StampKind,
    },
    NumberedStep {
        center: Point,
        radius: f32,
        number: u32,
    },
    Blur {
        rect: RectF,
        radius: u32,
    },
    Pixelate {
        rect: RectF,
        block_size: u32,
    },
}

impl Shape {
    /// RC12 B05-N10: petakan setiap titik/bidang dengan `f`. Dipakai saat
    /// crop, rotasi, atau flip diubah supaya anotasi tetap menempel pada
    /// isi gambar, bukan pada koordinat layar lama.
    pub fn map_points<F: Fn(Point) -> Point>(&self, f: &F) -> Shape {
        match self {
            Shape::Line { from, to } => Shape::Line {
                from: f(*from),
                to: f(*to),
            },
            Shape::Arrow { from, to } => Shape::Arrow {
                from: f(*from),
                to: f(*to),
            },
            Shape::Rectangle { rect, filled } => Shape::Rectangle {
                rect: RectF::from_corners(
                    f(Point::new(rect.x, rect.y)),
                    f(Point::new(rect.x + rect.width, rect.y + rect.height)),
                )
                .normalized(),
                filled: *filled,
            },
            Shape::Ellipse { rect, filled } => Shape::Ellipse {
                rect: RectF::from_corners(
                    f(Point::new(rect.x, rect.y)),
                    f(Point::new(rect.x + rect.width, rect.y + rect.height)),
                )
                .normalized(),
                filled: *filled,
            },
            Shape::Pen { points } => Shape::Pen {
                points: points.iter().map(|point| f(*point)).collect(),
            },
            Shape::Highlighter { points } => Shape::Highlighter {
                points: points.iter().map(|point| f(*point)).collect(),
            },
            Shape::Text {
                position,
                text,
                font_size,
                background,
                style,
            } => Shape::Text {
                position: f(*position),
                text: text.clone(),
                font_size: *font_size,
                background: *background,
                style: *style,
            },
            Shape::Stamp {
                center,
                radius,
                kind,
            } => Shape::Stamp {
                center: f(*center),
                radius: *radius,
                kind: *kind,
            },
            Shape::NumberedStep {
                center,
                radius,
                number,
            } => Shape::NumberedStep {
                center: f(*center),
                radius: *radius,
                number: *number,
            },
            Shape::Blur { rect, radius } => Shape::Blur {
                rect: RectF::from_corners(
                    f(Point::new(rect.x, rect.y)),
                    f(Point::new(rect.x + rect.width, rect.y + rect.height)),
                )
                .normalized(),
                radius: *radius,
            },
            Shape::Pixelate { rect, block_size } => Shape::Pixelate {
                rect: RectF::from_corners(
                    f(Point::new(rect.x, rect.y)),
                    f(Point::new(rect.x + rect.width, rect.y + rect.height)),
                )
                .normalized(),
                block_size: *block_size,
            },
        }
    }

    pub fn bounds(&self) -> RectF {
        match self {
            Shape::Line { from, to } | Shape::Arrow { from, to } => RectF::from_corners(*from, *to),
            Shape::Rectangle { rect, .. }
            | Shape::Ellipse { rect, .. }
            | Shape::Blur { rect, .. }
            | Shape::Pixelate { rect, .. } => rect.normalized(),
            Shape::Pen { points } | Shape::Highlighter { points } => points_bounds(points),
            Shape::Text {
                position,
                text,
                font_size,
                background,
                style,
            } => {
                let (w, h) = text_extent(text, *font_size);
                let rect = RectF::new(position.x, position.y, w, h);
                // The painted background chip extends past the glyph
                // box; selection and rotation must cover it too.
                if background.is_some() {
                    rect.expanded(style.bg_padding.max(0.0))
                } else {
                    rect
                }
            }
            Shape::NumberedStep { center, radius, .. } | Shape::Stamp { center, radius, .. } => {
                RectF::new(
                    center.x - radius,
                    center.y - radius,
                    radius * 2.0,
                    radius * 2.0,
                )
            }
        }
    }

    /// RC10: skala bentuk terhadap titik jangkar (handle resize).
    /// Faktor dijepit agar tidak kolaps/negatif.
    pub fn scale(&mut self, anchor: Point, fx: f32, fy: f32) {
        let fx = fx.clamp(0.05, 20.0);
        let fy = fy.clamp(0.05, 20.0);
        fn map(p: &mut Point, anchor: Point, fx: f32, fy: f32) {
            p.x = anchor.x + (p.x - anchor.x) * fx;
            p.y = anchor.y + (p.y - anchor.y) * fy;
        }
        match self {
            Shape::Line { from, to } | Shape::Arrow { from, to } => {
                map(from, anchor, fx, fy);
                map(to, anchor, fx, fy);
            }
            Shape::Rectangle { rect, .. }
            | Shape::Ellipse { rect, .. }
            | Shape::Blur { rect, .. }
            | Shape::Pixelate { rect, .. } => {
                let mut a = Point::new(rect.x, rect.y);
                let mut b = Point::new(rect.right(), rect.bottom());
                map(&mut a, anchor, fx, fy);
                map(&mut b, anchor, fx, fy);
                *rect = RectF::from_corners(a, b);
            }
            Shape::Pen { points } | Shape::Highlighter { points } => {
                for point in points {
                    map(point, anchor, fx, fy);
                }
            }
            Shape::Text {
                position,
                font_size,
                ..
            } => {
                map(position, anchor, fx, fy);
                // Font size follows the geometric mean so a wide-only
                // or tall-only resize still grows/shrinks the text.
                *font_size = (*font_size * (fx * fy).sqrt()).clamp(6.0, 400.0);
            }
            Shape::NumberedStep { center, radius, .. } | Shape::Stamp { center, radius, .. } => {
                map(center, anchor, fx, fy);
                *radius = (*radius * (fx * fy).sqrt()).clamp(4.0, 600.0);
            }
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        fn shift(p: &mut Point, dx: f32, dy: f32) {
            p.x += dx;
            p.y += dy;
        }
        match self {
            Shape::Line { from, to } | Shape::Arrow { from, to } => {
                shift(from, dx, dy);
                shift(to, dx, dy);
            }
            Shape::Rectangle { rect, .. }
            | Shape::Ellipse { rect, .. }
            | Shape::Blur { rect, .. }
            | Shape::Pixelate { rect, .. } => {
                *rect = rect.translated(dx, dy);
            }
            Shape::Pen { points } | Shape::Highlighter { points } => {
                for p in points {
                    shift(p, dx, dy);
                }
            }
            Shape::Text { position, .. } => shift(position, dx, dy),
            Shape::NumberedStep { center, .. } | Shape::Stamp { center, .. } => {
                shift(center, dx, dy)
            }
        }
    }
}

fn points_bounds(points: &[Point]) -> RectF {
    let mut iter = points.iter();
    let Some(first) = iter.next() else {
        return RectF::default();
    };
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.x, first.y, first.x, first.y);
    for p in iter {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    RectF::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

/// Estimated rendered size of `text` at `font_size`, in document
/// pixels. RC11: metrik font proporsional (rata-rata \u00b10,55 em per
/// karakter, tinggi baris 1,25 em) mengikuti font sistem yang
/// dipakai preview + ekspor GDI, bukan lagi glyph blok 3x5.
/// Nilai persis per baris datang dari mask rasterizer saat render;
/// perkiraan ini hanya untuk bounds/seleksi/latar.
pub fn text_extent(text: &str, font_size: f32) -> (f32, f32) {
    let font_size = font_size.clamp(1.0, 400.0);
    let width = text
        .lines()
        .map(|line| {
            line.chars()
                .map(|ch| char_advance_factor(ch) * font_size)
                .sum::<f32>()
        })
        .fold(0.0f32, f32::max);
    let height = text.lines().count().max(1) as f32 * font_size * 1.25;
    (width, height)
}

/// Lebar maju relatif (em) satu karakter untuk perkiraan dan
/// rasterizer vektor fallback. Mono memakai lebar tetap di
/// rasterizer; di sini faktor proporsional cukup untuk bounds.
fn char_advance_factor(ch: char) -> f32 {
    match ch {
        ' ' => 0.30,
        '\t' => 1.20,
        'i' | 'l' | 'j' | 'I' | '|' | '.' | ',' | ':' | ';' | '\'' | '!' | '`' => 0.30,
        'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '{' | '}' | '-' | '/' | '\\' => 0.38,
        'm' | 'w' => 0.86,
        'M' | 'W' => 0.94,
        'A'..='Z' => 0.68,
        '0'..='9' => 0.58,
        // CJK / full-width glyphs advance a full em in system fonts.
        '\u{1100}'..='\u{11FF}'
        | '\u{2E80}'..='\u{9FFF}'
        | '\u{AC00}'..='\u{D7AF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FF00}'..='\u{FF60}' => 1.0,
        _ => 0.55,
    }
}

/// Rotate `point` around `center` by `degrees` clockwise (screen
/// coordinates, y down). Pure helper shared by hit-testing, the
/// selection frame, and resize maths.
pub fn rotate_point_around(point: Point, center: Point, degrees: f32) -> Point {
    if degrees.abs() < 0.0001 {
        return point;
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (dx, dy) = (point.x - center.x, point.y - center.y);
    Point::new(
        center.x + dx * cos - dy * sin,
        center.y + dx * sin + dy * cos,
    )
}

/// Map an object direction angle through an orthogonal document
/// transform whose linear part sends the x axis to `axis_x` and the
/// y axis to `axis_y` (each a unit vector). Rotation adds its angle;
/// a flip mirrors the direction (flip H: 180-deg, flip V: -deg).
pub fn transform_direction_deg(degrees: f32, axis_x: Point, axis_y: Point) -> f32 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let x = cos * axis_x.x + sin * axis_y.x;
    let y = cos * axis_x.y + sin * axis_y.y;
    let value = y.atan2(x).to_degrees().rem_euclid(360.0);
    // Avoid 359.99999 for exact quarter turns.
    if (value - value.round()).abs() < 0.0001 {
        value.round().rem_euclid(360.0)
    } else {
        value
    }
}

/// Resize factors for one selection handle (0..8 clockwise from
/// top-left). `start`/`point` are the press/current points in the
/// object's unrotated frame, `anchor` the opposite handle, `bounds`
/// the unrotated bounds at press time. Shift resizes symmetrically
/// around the bounds centre; Ctrl snaps the resulting size to a
/// 5 document-pixel grid. Returns (fx, fy, scale_anchor).
pub fn resize_factors(
    index: usize,
    start: Point,
    point: Point,
    anchor: Point,
    bounds: RectF,
    ctrl_snap: bool,
    shift_symmetric: bool,
) -> (f32, f32, Point) {
    let scale_anchor = if shift_symmetric {
        bounds.center()
    } else {
        anchor
    };
    let factor = |current: f32, from: f32, origin: f32, size: f32, locked: bool| -> f32 {
        if locked || size <= 0.0 || (from - origin).abs() < 0.0001 {
            return 1.0;
        }
        let mut value = ((current - origin) / (from - origin)).clamp(0.05, 20.0);
        if ctrl_snap {
            // Snap the resulting dimension to the nearest 5 px.
            let snapped = (size * value / 5.0).round() * 5.0;
            if snapped > 0.0 {
                value = (snapped / size).clamp(0.05, 20.0);
            }
        }
        value
    };
    let fx = factor(
        point.x,
        start.x,
        scale_anchor.x,
        bounds.width,
        matches!(index, 1 | 5),
    );
    let fy = factor(
        point.y,
        start.y,
        scale_anchor.y,
        bounds.height,
        matches!(index, 3 | 7),
    );
    (fx, fy, scale_anchor)
}

/// Clamp pan so at least `margin` screen pixels of the image stay
/// inside the canvas on each axis; the image can never be panned
/// completely out of sight. All values are screen pixels; `pan` is
/// the offset from the centred position.
pub fn clamp_pan(
    pan: (f32, f32),
    canvas: (f32, f32),
    image: (f32, f32),
    margin: f32,
) -> (f32, f32) {
    let clamp_axis = |pan: f32, canvas: f32, image: f32| -> f32 {
        // Centred origin is (canvas-image)/2 + pan; keep the image
        // overlapping the canvas by at least `margin`.
        let lo = margin - image - (canvas - image) / 2.0;
        let hi = canvas - margin - (canvas - image) / 2.0;
        if lo <= hi { pan.clamp(lo, hi) } else { pan }
    };
    (
        clamp_axis(pan.0, canvas.0, image.0),
        clamp_axis(pan.1, canvas.1, image.1),
    )
}

/// Rasio kontras WCAG 2.x antara dua warna sRGB (1,0..=21,0).
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    fn luminance(color: Color) -> f32 {
        let channel = |value: u8| {
            let value = value as f32 / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
    }
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Warna isian slider kontras. RC11: isian TEAL gelap lama
/// (#0F766E di trek #30363D) hanya \u00b12,23:1; tema gelap memakai
/// aksen lebih terang agar >= 3:1 terhadap trek maupun latar.
pub fn slider_fill_color(dark: bool) -> Color {
    if dark {
        Color::rgb(0x14, 0xB8, 0xA6)
    } else {
        Color::rgb(0x0F, 0x76, 0x6E)
    }
}

/// Preview tajam (master 3.1): zoom >= 100% memakai filter
/// NEAREST/pixel-grid, di bawah 100% LINEAR agar downscale halus.
pub fn preview_uses_nearest(px: f32) -> bool {
    px >= 1.0
}

/// B05-N1: press primer selalu memulai interaksi kanvas; pan
/// bila tombol tengah, atau Space ditahan dan pengguna tidak
/// sedang mengetik di kotak teks (Space adalah karakter di sana).
pub fn canvas_press_is_pan(middle_pressed: bool, space_down: bool, typing: bool) -> bool {
    middle_pressed || (space_down && !typing)
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditorObject {
    pub id: ObjectId,
    pub shape: Shape,
    pub color: Color,
    pub thickness: f32,
    /// Rotasi objek derajat searah jarum jam (RC10 handle putar).
    pub rotation_deg: f32,
}

impl EditorObject {
    /// Blur/Pixelate are axis-aligned censor regions: rotation is
    /// not offered for them, because rotating the blurred patch
    /// would expose unblurred corners of the original.
    pub fn is_censor(&self) -> bool {
        matches!(self.shape, Shape::Blur { .. } | Shape::Pixelate { .. })
    }

    /// Bounds before object rotation, expanded by half the stroke.
    pub fn unrotated_bounds(&self) -> RectF {
        self.shape
            .bounds()
            .expanded((self.thickness / 2.0).max(1.0))
    }

    pub fn center(&self) -> Point {
        self.unrotated_bounds().center()
    }

    /// The four bounds corners after rotation, clockwise from the
    /// unrotated top-left. The selection frame draws these.
    pub fn rotated_corners(&self) -> [Point; 4] {
        let b = self.unrotated_bounds();
        let center = b.center();
        [
            Point::new(b.x, b.y),
            Point::new(b.right(), b.y),
            Point::new(b.right(), b.bottom()),
            Point::new(b.x, b.bottom()),
        ]
        .map(|corner| rotate_point_around(corner, center, self.rotation_deg))
    }

    /// Axis-aligned bounds of the rotated object.
    pub fn bounds(&self) -> RectF {
        if self.rotation_deg.abs() < 0.01 {
            return self.unrotated_bounds();
        }
        let corners = self.rotated_corners();
        points_bounds(&corners)
    }

    /// Hit test in document space: inverse-rotate the point into
    /// the object's unrotated frame, then test the plain bounds.
    pub fn contains_point(&self, point: Point, tolerance: f32) -> bool {
        let local = rotate_point_around(point, self.center(), -self.rotation_deg);
        self.unrotated_bounds().contains(local, tolerance)
    }
}

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct DocumentState {
    crop: Option<Rect>,
    rotation: Rotation,
    flip_horizontal: bool,
    flip_vertical: bool,
    scale: f32,
    padding: Padding,
    objects: Vec<EditorObject>,
    next_id: ObjectId,
    next_step_number: u32,
}

impl Default for DocumentState {
    fn default() -> Self {
        Self {
            crop: None,
            rotation: Rotation::Deg0,
            flip_horizontal: false,
            flip_vertical: false,
            scale: 1.0,
            padding: Padding::default(),
            objects: Vec::new(),
            next_id: 1,
            next_step_number: 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EditorDocument {
    base_width: u32,
    base_height: u32,
    state: DocumentState,
    selection: Option<ObjectId>,
    undo_stack: Vec<(DocumentState, Option<ObjectId>)>,
    redo_stack: Vec<(DocumentState, Option<ObjectId>)>,
    /// Monotonic mutation counter (K2). Every document mutation goes
    /// through `mark_dirty`, so the UI can tell "changed since save /
    /// since the size estimate was computed" without guessing.
    revision: u64,
}

impl EditorDocument {
    pub fn new(base_width: u32, base_height: u32) -> Self {
        Self {
            base_width,
            base_height,
            state: DocumentState::default(),
            selection: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            revision: 0,
        }
    }

    /// Single dirty-flag helper (K2): EVERY mutation of the document
    /// (add, move, property change, delete, crop, undo/redo, rotate/flip,
    /// padding, scale) must call this. The UI mirrors it into its texture
    /// dirty flag + debounced size estimate.
    pub fn mark_dirty(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn base_dimensions(&self) -> (u32, u32) {
        (self.base_width, self.base_height)
    }

    /// Dimensions after crop + rotation (document space, before scale/padding).
    pub fn document_dimensions(&self) -> (u32, u32) {
        let (w, h) = match self.state.crop {
            Some(crop) => (crop.width, crop.height),
            None => (self.base_width, self.base_height),
        };
        if self.state.rotation.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Final export dimensions after scale and padding.
    pub fn output_dimensions(&self) -> (u32, u32) {
        let (w, h) = self.document_dimensions();
        let scaled_w = ((w as f32 * self.state.scale).round() as u32).max(1);
        let scaled_h = ((h as f32 * self.state.scale).round() as u32).max(1);
        let pad = &self.state.padding;
        (
            scaled_w + pad.left + pad.right,
            scaled_h + pad.top + pad.bottom,
        )
    }

    pub fn crop(&self) -> Option<Rect> {
        self.state.crop
    }
    pub fn rotation(&self) -> Rotation {
        self.state.rotation
    }
    pub fn flip_horizontal(&self) -> bool {
        self.state.flip_horizontal
    }
    pub fn flip_vertical(&self) -> bool {
        self.state.flip_vertical
    }
    pub fn scale(&self) -> f32 {
        self.state.scale
    }
    pub fn padding(&self) -> Padding {
        self.state.padding
    }
    pub fn objects(&self) -> &[EditorObject] {
        &self.state.objects
    }
    pub fn selection(&self) -> Option<ObjectId> {
        self.selection
    }
    pub fn selected_object(&self) -> Option<&EditorObject> {
        let id = self.selection?;
        self.state.objects.iter().find(|o| o.id == id)
    }
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn record_history(&mut self) {
        // Every history-recorded mutation is a document change (K2).
        self.mark_dirty();
        // RC10 S247: seleksi ikut disimpan agar Undo
        // memulihkan seleksi, bukan menghilangkannya.
        self.undo_stack.push((self.state.clone(), self.selection));
        if self.undo_stack.len() > HISTORY_LIMIT {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some((previous, selection)) = self.undo_stack.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.state, previous);
        self.redo_stack.push((current, self.selection));
        self.selection = selection;
        self.prune_selection();
        self.mark_dirty();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some((next, selection)) = self.redo_stack.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.state, next);
        self.undo_stack.push((current, self.selection));
        self.selection = selection;
        self.prune_selection();
        self.mark_dirty();
        true
    }

    fn prune_selection(&mut self) {
        if let Some(id) = self.selection
            && !self.state.objects.iter().any(|o| o.id == id)
        {
            self.selection = None;
        }
    }

    // -- Transform mutations -------------------------------------------------

    /// Sets (or clears) the crop rectangle in base-image pixels. The rect is
    /// clamped to the base image; an empty intersection clears the crop, and
    /// a full-frame rect normalises to `None` (no crop). Non-destructive:
    /// the base image is untouched and undo/redo restores the prior crop.
    pub fn set_crop(&mut self, crop: Option<Rect>) {
        let full = Rect::new(0, 0, self.base_width, self.base_height);
        let clamped = crop
            .and_then(|c| c.intersection(full))
            .filter(|c| *c != full);
        if clamped == self.state.crop {
            return;
        }
        // B05-N10: anotasi ikut bergeser bersama isi gambar.
        self.remap_objects(|document| document.state.crop = clamped);
    }

    /// Applies a finished [`CropSession`] as one undoable step.
    pub fn apply_crop_session(&mut self, session: &CropSession) {
        self.set_crop(Some(session.result_rect()));
    }

    pub fn rotate_cw(&mut self) {
        self.remap_objects(|document| {
            document.state.rotation = document.state.rotation.rotated_cw();
        });
    }

    pub fn rotate_ccw(&mut self) {
        self.remap_objects(|document| {
            document.state.rotation = document.state.rotation.rotated_ccw();
        });
    }

    pub fn set_flip(&mut self, horizontal: bool, vertical: bool) {
        if horizontal == self.state.flip_horizontal && vertical == self.state.flip_vertical {
            return;
        }
        self.remap_objects(|document| {
            document.state.flip_horizontal = horizontal;
            document.state.flip_vertical = vertical;
        });
    }

    // The stored geometry composes flip before rotation
    // (document = R * F * base), so toggling a flip flag alone
    // mirrors the BASE image: after a 90/270 rotation that shows
    // up as a flip on the other axis. The buttons must mirror the
    // document as currently shown (F * R * F * base), and
    // F * R(theta) = R(-theta) * F, so the rotation is negated
    // together with the flag. Toggling twice restores both.
    pub fn toggle_flip_horizontal(&mut self) {
        self.remap_objects(|document| {
            document.state.rotation = document.state.rotation.negated();
            document.state.flip_horizontal = !document.state.flip_horizontal;
        });
    }

    pub fn toggle_flip_vertical(&mut self) {
        self.remap_objects(|document| {
            document.state.rotation = document.state.rotation.negated();
            document.state.flip_vertical = !document.state.flip_vertical;
        });
    }

    /// Resize scale relative to document space, clamped to 0.05..=8.
    pub fn set_scale(&mut self, scale: f32) {
        let scale = scale.clamp(0.05, 8.0);
        if (scale - self.state.scale).abs() < f32::EPSILON {
            return;
        }
        self.record_history();
        self.state.scale = scale;
    }

    /// Sets the scale so the output width (before padding) matches `width`.
    pub fn resize_to_width(&mut self, width: u32) {
        let (doc_w, _) = self.document_dimensions();
        if doc_w > 0 {
            self.set_scale(width as f32 / doc_w as f32);
        }
    }

    pub fn set_padding(&mut self, padding: Padding) {
        if padding == self.state.padding {
            return;
        }
        self.record_history();
        self.state.padding = padding;
    }

    // -- Object mutations ----------------------------------------------------

    pub fn add_object(&mut self, shape: Shape, color: Color, thickness: f32) -> ObjectId {
        self.record_history();
        let id = self.state.next_id;
        self.state.next_id += 1;
        if let Shape::NumberedStep { number, .. } = &shape {
            self.state.next_step_number = self.state.next_step_number.max(number + 1);
        }
        self.state.objects.push(EditorObject {
            id,
            shape,
            color,
            thickness: thickness.max(0.5),
            rotation_deg: 0.0,
        });
        self.selection = Some(id);
        id
    }

    /// Adds a numbered step with the next automatic number (1, 2, 3, ...).
    pub fn add_numbered_step(&mut self, center: Point, radius: f32, color: Color) -> ObjectId {
        let number = self.state.next_step_number;
        self.add_object(
            Shape::NumberedStep {
                center,
                radius: radius.max(6.0),
                number,
            },
            color,
            2.0,
        )
    }

    pub fn select(&mut self, id: Option<ObjectId>) -> bool {
        match id {
            None => {
                self.selection = None;
                true
            }
            Some(id) if self.state.objects.iter().any(|o| o.id == id) => {
                self.selection = Some(id);
                true
            }
            Some(_) => false,
        }
    }

    /// Selects the topmost object whose bounds contain `point`.
    pub fn select_at(&mut self, point: Point) -> Option<ObjectId> {
        let hit = self
            .state
            .objects
            .iter()
            .rev()
            .find(|o| o.contains_point(point, 2.0))
            .map(|o| o.id);
        self.selection = hit;
        hit
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        self.record_history();
        self.state.objects.retain(|o| o.id != id);
        self.selection = None;
        true
    }

    /// Duplikasi objek terpilih (Ctrl+D), digeser 16 px.
    pub fn duplicate_selected(&mut self) -> Option<ObjectId> {
        let object = self.selected_object()?.clone();
        self.record_history();
        let id = self.state.next_id;
        self.state.next_id += 1;
        let mut copy = object;
        copy.id = id;
        copy.shape.translate(16.0, 16.0);
        self.state.objects.push(copy);
        self.selection = Some(id);
        Some(id)
    }

    /// Urutan layer: naik (+1, ke depan) / turun (-1).
    pub fn move_selected_layer(&mut self, delta: i32) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        let Some(index) = self.state.objects.iter().position(|o| o.id == id) else {
            return false;
        };
        let target = index as i32 + delta;
        if target < 0 || target >= self.state.objects.len() as i32 {
            return false;
        }
        self.record_history();
        self.state.objects.swap(index, target as usize);
        true
    }

    /// Putar objek terpilih; Shift snap 15 derajat.
    pub fn rotate_selected(&mut self, degrees: f32, snap_15: bool) -> bool {
        let Some(object) = self.selected_object() else {
            return false;
        };
        if object.is_censor() {
            return false;
        }
        let mut value = (object.rotation_deg + degrees).rem_euclid(360.0);
        if snap_15 {
            value = ((value / 15.0).round() * 15.0).rem_euclid(360.0);
        }
        if (value - object.rotation_deg).abs() < 0.0001 {
            return false;
        }
        let id = object.id;
        self.record_history();
        if let Some(object) = self.state.objects.iter_mut().find(|o| o.id == id) {
            object.rotation_deg = value;
            true
        } else {
            false
        }
    }

    pub fn set_selected_rotation_live(&mut self, degrees: f32, snap_15: bool) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        if let Some(object) = self.state.objects.iter_mut().find(|o| o.id == id) {
            if object.is_censor() {
                return false;
            }
            let mut value = degrees.rem_euclid(360.0);
            if snap_15 {
                value = ((value / 15.0).round() * 15.0).rem_euclid(360.0);
            }
            if (value - object.rotation_deg).abs() < 0.0001 {
                return false;
            }
            object.rotation_deg = value;
            self.mark_dirty();
            true
        } else {
            false
        }
    }

    pub fn add_stamp(&mut self, kind: StampKind, center: Point, color: Color) -> ObjectId {
        self.add_object(
            Shape::Stamp {
                center,
                radius: 28.0,
                kind,
            },
            color,
            5.0,
        )
    }

    pub fn move_selected(&mut self, dx: f32, dy: f32) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        self.record_history();
        if let Some(object) = self.state.objects.iter_mut().find(|o| o.id == id) {
            object.shape.translate(dx, dy);
            true
        } else {
            false
        }
    }

    pub fn recolor_selected(&mut self, color: Color) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        self.record_history();
        if let Some(object) = self.state.objects.iter_mut().find(|o| o.id == id) {
            object.color = color;
            true
        } else {
            false
        }
    }

    pub fn set_selected_thickness(&mut self, thickness: f32) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        self.record_history();
        if let Some(object) = self.state.objects.iter_mut().find(|o| o.id == id) {
            object.thickness = thickness.max(0.5);
            true
        } else {
            false
        }
    }

    pub fn clear_objects(&mut self) {
        if self.state.objects.is_empty() {
            return;
        }
        self.record_history();
        self.state.objects.clear();
        self.selection = None;
    }

    // -- Live-gesture mutations (UI drags / typing) --------------------------
    //
    // A drag or a typing session must be ONE undo step, not one per frame or
    // keystroke. The UI calls [`Self::record_history_snapshot`] once when the
    // gesture starts, then the `*_live` methods below mutate without
    // recording further history.

    /// Records one undo snapshot for a gesture that is about to mutate live.
    pub fn record_history_snapshot(&mut self) {
        self.record_history();
    }

    /// Menggeser objek terpilih tanpa mencatat history. Pemanggil mencatat
    /// satu snapshot di awal rentetan dorongan panah, lalu memanggil ini
    /// untuk setiap langkah. Satu langkah undo mengembalikan seluruh rentetan.
    pub fn nudge_selected_live(&mut self, dx: f32, dy: f32) -> bool {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return false;
        }
        let Some(id) = self.selection else {
            return false;
        };
        let Some(object) = self.state.objects.iter_mut().find(|o| o.id == id) else {
            return false;
        };
        object.shape = object.shape.map_points(&|point| Point {
            x: point.x + dx,
            y: point.y + dy,
        });
        self.mark_dirty();
        true
    }

    /// Moves the selected object without recording history (see above).
    /// RC10: ganti bentuk objek terpilih (resize dari salinan awal
    /// gestur) tanpa mencatat history.
    pub fn set_selected_shape_live(&mut self, shape: Shape) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        match self.state.objects.iter_mut().find(|o| o.id == id) {
            Some(object) => {
                object.shape = shape;
                self.mark_dirty();
                true
            }
            None => false,
        }
    }

    pub fn translate_selected_live(&mut self, dx: f32, dy: f32) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        match self.state.objects.iter_mut().find(|o| o.id == id) {
            Some(object) => {
                object.shape.translate(dx, dy);
                self.mark_dirty();
                true
            }
            None => false,
        }
    }

    /// Rewrites the selected text object in place without recording history,
    /// so the sub-bar input edits the placed text live before export.
    pub fn update_selected_text_live(
        &mut self,
        text: &str,
        background: Option<Color>,
        font_size: f32,
    ) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        match self.state.objects.iter_mut().find(|o| o.id == id) {
            Some(EditorObject {
                shape:
                    Shape::Text {
                        text: current,
                        background: current_bg,
                        font_size: current_size,
                        ..
                    },
                ..
            }) => {
                *current = text.to_string();
                *current_bg = background;
                *current_size = font_size.max(8.0);
                self.mark_dirty();
                true
            }
            _ => false,
        }
    }

    pub fn set_selected_text_style_live(&mut self, style: TextStyle) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        match self.state.objects.iter_mut().find(|o| o.id == id) {
            Some(EditorObject {
                shape: Shape::Text { style: current, .. },
                ..
            }) => {
                *current = style;
                self.mark_dirty();
                true
            }
            _ => false,
        }
    }

    /// Recolours the selected object without recording history; the UI
    /// records one snapshot for the whole picker gesture.
    pub fn recolor_selected_live(&mut self, color: Color) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        match self.state.objects.iter_mut().find(|o| o.id == id) {
            Some(object) => {
                object.color = color;
                self.mark_dirty();
                true
            }
            None => false,
        }
    }

    /// Changes the selected object's thickness without recording history
    /// (one snapshot per slider gesture, taken by the UI).
    pub fn set_selected_thickness_live(&mut self, thickness: f32) -> bool {
        let Some(id) = self.selection else {
            return false;
        };
        match self.state.objects.iter_mut().find(|o| o.id == id) {
            Some(object) => {
                object.thickness = thickness.max(0.5);
                self.mark_dirty();
                true
            }
            None => false,
        }
    }

    /// `(text, background, font_size)` of the selected object, if it is text.
    pub fn selected_text(&self) -> Option<(String, Option<Color>, f32)> {
        match &self.selected_object()?.shape {
            Shape::Text {
                text,
                background,
                font_size,
                ..
            } => Some((text.clone(), *background, *font_size)),
            _ => None,
        }
    }

    /// Renders crop/flip/rotate/scale/padding WITHOUT vector objects. The UI
    /// uses this as the canvas texture and draws objects as a vector overlay,
    /// so dragging, recolouring and text editing preview instantly without
    /// re-rendering the whole image. Export still uses [`Self::render`].
    pub fn render_without_objects(&self, base: &ImageBuffer) -> Result<ImageBuffer, EditorError> {
        let mut copy = self.clone();
        copy.undo_stack.clear();
        copy.redo_stack.clear();
        copy.selection = None;
        copy.state.objects.clear();
        copy.render(base)
    }

    /// RC9 1.3 eyedropper: warna piksel akurat 1:1 dari buffer
    /// gambar ASLI pada titik ruang dokumen. Crop, rotasi, dan
    /// flip diperhitungkan lewat transform yang sama dengan
    /// render; objek vektor, padding, dan skala ekspor tidak
    /// ikut (yang diambil warna gambarnya, bukan overlay).
    /// `None` bila titik di luar dokumen.
    pub fn sample_base_pixel(&self, base: &ImageBuffer, point: Point) -> Option<Color> {
        if base.width != self.base_width || base.height != self.base_height {
            return None;
        }
        let (doc_w, doc_h) = self.document_dimensions();
        if point.x < 0.0 || point.y < 0.0 || point.x >= doc_w as f32 || point.y >= doc_h as f32 {
            return None;
        }
        let crop = self
            .state
            .crop
            .unwrap_or_else(|| Rect::new(0, 0, base.width, base.height));
        let (cx, cy) = self.document_to_crop(
            point.x.floor() as u32,
            point.y.floor() as u32,
            crop.width,
            crop.height,
        );
        let sx = crop.x.checked_add_unsigned(cx)?;
        let sy = crop.y.checked_add_unsigned(cy)?;
        if sx < 0 || sy < 0 || sx >= base.width as i32 || sy >= base.height as i32 {
            return None;
        }
        let idx = (sy as usize * base.width as usize + sx as usize) * 4;
        let pixel = base.rgba.get(idx..idx + 4)?;
        Some(Color::rgba(pixel[0], pixel[1], pixel[2], pixel[3]))
    }

    /// Ada objek Blur/Pixelate? Preview-nya dihitung worker latar
    /// (master 1.5/S7), bukan di thread UI.
    pub fn has_censor_objects(&self) -> bool {
        self.state
            .objects
            .iter()
            .any(|object| matches!(object.shape, Shape::Blur { .. } | Shape::Pixelate { .. }))
    }

    /// Render hanya objek Blur/Pixelate di atas base (crop/flip/
    /// rotate/padding sama seperti render penuh). Dipakai worker
    /// preview latar: UI menggambar objek vektor lain di atasnya,
    /// jadi tidak ada gambar ganda dan thread UI tidak pernah
    /// menjalankan blur area besar.
    pub fn render_censor_only(&self, base: &ImageBuffer) -> Result<ImageBuffer, EditorError> {
        let mut copy = self.clone();
        copy.undo_stack.clear();
        copy.redo_stack.clear();
        copy.selection = None;
        copy.state
            .objects
            .retain(|object| matches!(object.shape, Shape::Blur { .. } | Shape::Pixelate { .. }));
        copy.render(base)
    }

    // -- Rendering -----------------------------------------------------------

    /// Renders the document over the base image into a new [`ImageBuffer`].
    /// Teks memakai rasterizer vektor anti-alias bawaan; jalur
    /// Windows memakai [`Self::render_with_text_rasterizer`] dengan
    /// font sistem (GDI) agar sama rupa dengan preview.
    pub fn render(&self, base: &ImageBuffer) -> Result<ImageBuffer, EditorError> {
        self.render_rgba(base.width, base.height, &base.rgba)
    }

    /// Render dengan rasterizer teks platform (mis. GDI font
    /// sistem di Windows). Rasterizer mengembalikan mask coverage
    /// satu baris; `None` berarti pakai fallback vektor bawaan
    /// yang tetap anti-alias. Komposit, bayangan/stroke, rotasi
    /// supersampled, dan pemotongan crop tetap di sini sehingga
    /// urutan objek dan hasil akhir konsisten di semua jalur.
    pub fn render_with_text_rasterizer(
        &self,
        base: &ImageBuffer,
        rasterizer: TextRasterizer,
    ) -> Result<ImageBuffer, EditorError> {
        self.render_rgba_inner(base.width, base.height, &base.rgba, Some(rasterizer))
    }

    pub fn render_rgba(
        &self,
        base_width: u32,
        base_height: u32,
        rgba: &[u8],
    ) -> Result<ImageBuffer, EditorError> {
        self.render_rgba_inner(base_width, base_height, rgba, None)
    }

    fn render_rgba_inner(
        &self,
        base_width: u32,
        base_height: u32,
        rgba: &[u8],
        rasterizer: Option<TextRasterizer>,
    ) -> Result<ImageBuffer, EditorError> {
        if base_width != self.base_width || base_height != self.base_height {
            return Err(EditorError::BaseSizeMismatch {
                expected: (self.base_width, self.base_height),
                actual: (base_width, base_height),
            });
        }
        let expected = base_width as usize * base_height as usize * 4;
        if rgba.len() != expected {
            return Err(EditorError::InvalidBuffer {
                expected,
                actual: rgba.len(),
            });
        }

        let crop = self
            .state
            .crop
            .unwrap_or_else(|| Rect::new(0, 0, base_width, base_height));
        if crop.is_empty() {
            return Err(EditorError::EmptyCrop);
        }

        // Crop + flip + rotate into document space.
        let (doc_w, doc_h) = self.document_dimensions();
        let mut canvas = Canvas::new(doc_w, doc_h);
        for dy in 0..doc_h {
            for dx in 0..doc_w {
                let (cx, cy) = self.document_to_crop(dx, dy, crop.width, crop.height);
                let sx = crop.x as u32 + cx;
                let sy = crop.y as u32 + cy;
                let idx = (sy as usize * base_width as usize + sx as usize) * 4;
                canvas.set_pixel(
                    dx as i32,
                    dy as i32,
                    Color::rgba(rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]),
                );
            }
        }

        for object in &self.state.objects {
            draw_object_rotated(&mut canvas, object, rasterizer);
        }

        // Resize scale (nearest neighbour keeps screenshot text crisp).
        let scaled_w = ((doc_w as f32 * self.state.scale).round() as u32).max(1);
        let scaled_h = ((doc_h as f32 * self.state.scale).round() as u32).max(1);
        let scaled = if scaled_w == doc_w && scaled_h == doc_h {
            canvas
        } else {
            let mut out = Canvas::new(scaled_w, scaled_h);
            for y in 0..scaled_h {
                let sy = (y as u64 * doc_h as u64 / scaled_h as u64) as u32;
                for x in 0..scaled_w {
                    let sx = (x as u64 * doc_w as u64 / scaled_w as u64) as u32;
                    out.set_pixel(x as i32, y as i32, canvas.pixel(sx, sy));
                }
            }
            out
        };

        // Padding + frame.
        let pad = self.state.padding;
        if pad.top + pad.right + pad.bottom + pad.left == 0 && pad.frame_width == 0 {
            return Ok(ImageBuffer {
                width: scaled.width,
                height: scaled.height,
                rgba: scaled.pixels,
            });
        }
        let out_w = scaled_w + pad.left + pad.right;
        let out_h = scaled_h + pad.top + pad.bottom;
        let mut out = Canvas::filled(out_w, out_h, pad.background);
        for y in 0..scaled_h {
            for x in 0..scaled_w {
                out.set_pixel(
                    (x + pad.left) as i32,
                    (y + pad.top) as i32,
                    scaled.pixel(x, y),
                );
            }
        }
        if pad.frame_width > 0 {
            let fw = pad.frame_width.min(out_w / 2).min(out_h / 2).max(1);
            for y in 0..out_h {
                for x in 0..out_w {
                    if x < fw || y < fw || x >= out_w - fw || y >= out_h - fw {
                        out.set_pixel(x as i32, y as i32, pad.frame_color);
                    }
                }
            }
        }
        Ok(ImageBuffer {
            width: out.width,
            height: out.height,
            rgba: out.pixels,
        })
    }

    /// Maps a document-space pixel back to cropped-image coordinates,
    /// undoing rotation then flip.
    fn document_to_crop(&self, dx: u32, dy: u32, crop_w: u32, crop_h: u32) -> (u32, u32) {
        let (mut x, mut y) = match self.state.rotation {
            Rotation::Deg0 => (dx, dy),
            // Document is crop rotated 90° CW: doc(x,y) = crop(y, crop_h-1-x).
            Rotation::Deg90 => (dy, crop_h - 1 - dx),
            Rotation::Deg180 => (crop_w - 1 - dx, crop_h - 1 - dy),
            // Document is crop rotated 270° CW: doc(x,y) = crop(crop_w-1-y, x).
            Rotation::Deg270 => (crop_w - 1 - dy, dx),
        };
        if self.state.flip_horizontal {
            x = crop_w - 1 - x;
        }
        if self.state.flip_vertical {
            y = crop_h - 1 - y;
        }
        (x, y)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorError {
    BaseSizeMismatch {
        expected: (u32, u32),
        actual: (u32, u32),
    },
    InvalidBuffer {
        expected: usize,
        actual: usize,
    },
    EmptyCrop,
}

impl std::fmt::Display for EditorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BaseSizeMismatch { expected, actual } => write!(
                f,
                "Ukuran gambar dasar tidak cocok: dokumen {}x{}, gambar {}x{}",
                expected.0, expected.1, actual.0, actual.1
            ),
            Self::InvalidBuffer { expected, actual } => {
                write!(
                    f,
                    "Buffer RGBA tidak valid: perlu {expected} byte, diterima {actual} byte"
                )
            }
            Self::EmptyCrop => write!(f, "Area crop kosong"),
        }
    }
}

impl std::error::Error for EditorError {}

// ---------------------------------------------------------------------------
// Raster canvas
// ---------------------------------------------------------------------------

struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self::filled(width, height, Color::TRANSPARENT)
    }

    fn filled(width: u32, height: u32, color: Color) -> Self {
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for chunk in pixels.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&[color.r, color.g, color.b, color.a]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn pixel(&self, x: u32, y: u32) -> Color {
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        Color::rgba(
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        )
    }

    fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[idx..idx + 4].copy_from_slice(&[color.r, color.g, color.b, color.a]);
    }

    /// Alpha-over blend of `color` onto the existing pixel.
    fn blend_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        if color.a == 255 {
            self.set_pixel(x, y, color);
            return;
        }
        if color.a == 0 {
            return;
        }
        let dst = self.pixel(x as u32, y as u32);
        let sa = color.a as u32;
        let da = dst.a as u32;
        let out_a = sa + da * (255 - sa) / 255;
        if out_a == 0 {
            self.set_pixel(x, y, Color::TRANSPARENT);
            return;
        }
        let mix = |s: u8, d: u8| -> u8 {
            ((s as u32 * sa + d as u32 * da * (255 - sa) / 255) / out_a) as u8
        };
        self.set_pixel(
            x,
            y,
            Color::rgba(
                mix(color.r, dst.r),
                mix(color.g, dst.g),
                mix(color.b, dst.b),
                out_a as u8,
            ),
        );
    }

    fn fill_rect(&mut self, rect: RectF, color: Color) {
        let x0 = rect.x.floor() as i32;
        let y0 = rect.y.floor() as i32;
        let x1 = rect.right().ceil() as i32;
        let y1 = rect.bottom().ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend_pixel(x, y, color);
            }
        }
    }

    fn stamp(&mut self, center: Point, radius: f32, color: Color) {
        let r = radius.max(0.5);
        let x0 = (center.x - r).floor() as i32;
        let x1 = (center.x + r).ceil() as i32;
        let y0 = (center.y - r).floor() as i32;
        let y1 = (center.y + r).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = x as f32 - center.x;
                let dy = y as f32 - center.y;
                if dx * dx + dy * dy <= r * r {
                    self.blend_pixel(x, y, color);
                }
            }
        }
    }

    fn draw_line(&mut self, from: Point, to: Point, thickness: f32, color: Color) {
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let length = (dx * dx + dy * dy).sqrt();
        let steps = (length * 2.0).ceil().max(1.0) as u32;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            self.stamp(
                Point::new(from.x + dx * t, from.y + dy * t),
                thickness / 2.0,
                color,
            );
        }
    }

    fn draw_polyline(&mut self, points: &[Point], thickness: f32, color: Color) {
        if points.len() == 1 {
            self.stamp(points[0], thickness / 2.0, color);
            return;
        }
        for pair in points.windows(2) {
            self.draw_line(pair[0], pair[1], thickness, color);
        }
    }
}

/// Rasterisasi satu baris menjadi potongan mask (maks 48
/// karakter per potongan agar mask font besar/baris panjang
/// tetap terbatas). Rasterizer platform dicoba dulu; gagal =
/// fallback vektor anti-alias bawaan, bukan bitmap blok.
fn rasterize_line(
    line: &str,
    font_size: f32,
    style: TextStyle,
    rasterizer: Option<TextRasterizer>,
) -> Vec<TextMask> {
    let mut masks = Vec::new();
    let mut budget: usize = 64 * 1024 * 1024;
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut start = 0usize;
    while start < chars.len() {
        let end = (start + 48).min(chars.len());
        let byte_start = chars[start].0;
        let byte_end = if end < chars.len() {
            chars[end].0
        } else {
            line.len()
        };
        let chunk = &line[byte_start..byte_end];
        let request = TextRasterRequest {
            text: chunk,
            font_size,
            family: style.family,
            bold: style.bold,
            italic: style.italic,
        };
        let mask = rasterizer
            .and_then(|rasterize| rasterize(&request))
            .or_else(|| rasterize_text_fallback(&request));
        if let Some(mask) = mask {
            budget = budget.saturating_sub(mask.coverage.len());
            masks.push(mask);
            if budget == 0 {
                break;
            }
        }
        start = end;
    }
    masks
}

/// Komposit mask coverage dengan warna `color` pada jangkar
/// `anchor` (kiri-atas kotak em). Piksel di luar kanvas
/// terpotong bersih oleh `blend_pixel` (crop kanvas).
fn composite_text_mask(canvas: &mut Canvas, mask: &TextMask, anchor: Point, color: Color) {
    if color.a == 0 || mask.width == 0 || mask.height == 0 {
        return;
    }
    let left = (anchor.x - mask.origin.x).round() as i32;
    let top = (anchor.y - mask.origin.y).round() as i32;
    for y in 0..mask.height as i32 {
        let row = y as usize * mask.width as usize;
        for x in 0..mask.width as i32 {
            let coverage = mask.coverage.get(row + x as usize).copied().unwrap_or(0);
            if coverage == 0 {
                continue;
            }
            let alpha = (coverage as u32 * color.a as u32 / 255) as u8;
            if alpha > 0 {
                canvas.blend_pixel(left + x, top + y, color.with_alpha(alpha));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_styled_text(
    canvas: &mut Canvas,
    position: Point,
    text: &str,
    font_size: f32,
    color: Color,
    style: TextStyle,
    background: Option<Color>,
    rasterizer: Option<TextRasterizer>,
) {
    let font_size = font_size.clamp(1.0, 400.0);
    let line_height = font_size * 1.25;
    // Rasterisasi semua baris dulu: perataan memakai lebar maju
    // nyata dari font, bukan perkiraan jumlah karakter.
    let lines: Vec<Vec<TextMask>> = text
        .lines()
        .map(|line| rasterize_line(line, font_size, style, rasterizer))
        .collect();
    let line_width = |masks: &[TextMask]| masks.iter().map(|mask| mask.advance).sum::<f32>();
    let width = lines
        .iter()
        .map(|masks| line_width(masks))
        .fold(0.0f32, f32::max);
    if let Some(bg) = background {
        // Latar membulat mengikuti lebar maju nyata font dan
        // tinggi baris, sama seperti kotak preview.
        let pad = style.bg_padding.max(0.0);
        let height = lines.len().max(1) as f32 * line_height;
        let rect = RectF::new(
            position.x - pad,
            position.y - pad,
            width + pad * 2.0,
            height + pad * 2.0,
        );
        let radius = style.bg_radius.clamp(0.0, rect.height / 2.0);
        let x0 = rect.x.floor() as i32;
        let x1 = rect.right().ceil() as i32;
        let y0 = rect.y.floor() as i32;
        let y1 = rect.bottom().ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let cx = (x as f32).clamp(rect.x + radius, rect.right() - radius);
                let cy = (y as f32).clamp(rect.y + radius, rect.bottom() - radius);
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                // Anti-alias tepi membulat: coverage dari jarak
                // ke tepi radius (1 px transisi).
                let dist = (dx * dx + dy * dy).sqrt();
                let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    let alpha = (coverage * bg.a as f32).round() as u8;
                    canvas.blend_pixel(x, y, bg.with_alpha(alpha));
                }
            }
        }
    }
    for (index, masks) in lines.iter().enumerate() {
        let advance = line_width(masks);
        let x = match style.align {
            TextAlign::Left => position.x,
            TextAlign::Center => position.x + (width - advance) / 2.0,
            TextAlign::Right => position.x + (width - advance),
        };
        let y = position.y + index as f32 * line_height;
        let draw_masks = |canvas: &mut Canvas, offset: Point, tint: Color| {
            let mut cursor = x + offset.x;
            for mask in masks {
                composite_text_mask(canvas, mask, Point::new(cursor, y + offset.y), tint);
                cursor += mask.advance;
            }
        };
        if style.shadow {
            draw_masks(canvas, Point::new(2.0, 2.0), Color::rgba(0, 0, 0, 160));
        }
        if let Some(stroke) = style.stroke {
            for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                draw_masks(canvas, Point::new(dx, dy), stroke);
            }
        }
        draw_masks(canvas, Point::default(), color);
        if style.underline && advance > 0.0 {
            canvas.draw_line(
                Point::new(x, y + font_size * 1.08),
                Point::new(x + advance, y + font_size * 1.08),
                (font_size / 14.0).max(1.0),
                color,
            );
        }
    }
}

fn draw_stamp(
    canvas: &mut Canvas,
    center: Point,
    radius: f32,
    kind: StampKind,
    color: Color,
    thickness: f32,
) {
    let r = radius.max(6.0);
    let p = |dx: f32, dy: f32| Point::new(center.x + dx * r, center.y + dy * r);
    match kind {
        StampKind::Check => {
            canvas.draw_polyline(
                &[p(-0.7, 0.0), p(-0.2, 0.55), p(0.75, -0.6)],
                thickness,
                color,
            );
        }
        StampKind::Cross => {
            canvas.draw_line(p(-0.6, -0.6), p(0.6, 0.6), thickness, color);
            canvas.draw_line(p(0.6, -0.6), p(-0.6, 0.6), thickness, color);
        }
        StampKind::Star => {
            let mut points = Vec::new();
            for i in 0..=10 {
                let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                let dist = if i % 2 == 0 { 1.0 } else { 0.45 };
                points.push(p(dist * angle.cos(), dist * angle.sin()));
            }
            canvas.draw_polyline(&points, thickness, color);
        }
        StampKind::Exclaim => {
            canvas.draw_line(p(0.0, -0.75), p(0.0, 0.25), thickness * 1.4, color);
            canvas.stamp(p(0.0, 0.65), thickness * 0.9, color);
        }
        StampKind::Callout => {
            let rect = RectF::new(center.x - r, center.y - r * 0.7, r * 2.0, r * 1.1);
            let corners = [
                Point::new(rect.x, rect.y),
                Point::new(rect.right(), rect.y),
                Point::new(rect.right(), rect.bottom()),
                Point::new(center.x + r * 0.2, rect.bottom()),
                p(-0.1, 0.95),
                Point::new(center.x - r * 0.35, rect.bottom()),
                Point::new(rect.x, rect.bottom()),
            ];
            for i in 0..corners.len() {
                canvas.draw_line(
                    corners[i],
                    corners[(i + 1) % corners.len()],
                    thickness,
                    color,
                );
            }
        }
    }
}

/// Gambar objek dengan rotasi 0-360 derajat: render ke overlay
/// transparan seukuran bounds (bukan sekanvas, dan tidak
/// terpotong tepi kanvas sebelum diputar), lalu sampel balik
/// bilinear premultiplied dengan supersample 2x2 di sekitar
/// pusat bounds. Hasilnya tepi mulus anti-alias, bukan tangga
/// nearest-neighbour lama; pemotongan akhir mengikuti crop
/// kanvas di `blend_pixel`.
fn draw_object_rotated(
    canvas: &mut Canvas,
    object: &EditorObject,
    rasterizer: Option<TextRasterizer>,
) {
    if object.rotation_deg.abs() < 0.01
        || matches!(object.shape, Shape::Blur { .. } | Shape::Pixelate { .. })
    {
        draw_object(canvas, object, rasterizer);
        return;
    }
    // Overlay harus menampung seluruh lukisan objek sebelum
    // diputar: ketebalan garis, bayangan/stroke, dan padding
    // latar teks tidak boleh terpotong tepi overlay.
    let text_pad = match &object.shape {
        Shape::Text {
            background, style, ..
        } if background.is_some() => style.bg_padding.max(0.0),
        _ => 0.0,
    };
    let bounds = object
        .unrotated_bounds()
        .expanded(8.0 + object.thickness.max(0.0) + text_pad);
    let overlay_w = bounds.width.ceil().clamp(1.0, 16384.0) as u32;
    let overlay_h = bounds.height.ceil().clamp(1.0, 16384.0) as u32;
    let mut overlay = Canvas::new(overlay_w, overlay_h);
    let mut shifted = object.clone();
    shifted.shape.translate(-bounds.x, -bounds.y);
    draw_object(&mut overlay, &shifted, rasterizer);
    let center = object.center();
    let angle = object.rotation_deg.to_radians();
    let (sin, cos) = angle.sin_cos();
    let reach = (bounds.width.hypot(bounds.height) / 2.0 + 4.0).ceil() as i32;
    // Sampel bilinear premultiplied pada titik sumber (koordinat
    // overlay). Di luar overlay = transparan.
    let sample = |sx: f32, sy: f32| -> [f32; 4] {
        let x0 = sx.floor() as i32;
        let y0 = sy.floor() as i32;
        let fx = sx - x0 as f32;
        let fy = sy - y0 as f32;
        let mut acc = [0.0f32; 4];
        for (ox, oy, weight) in [
            (0, 0, (1.0 - fx) * (1.0 - fy)),
            (1, 0, fx * (1.0 - fy)),
            (0, 1, (1.0 - fx) * fy),
            (1, 1, fx * fy),
        ] {
            let (px, py) = (x0 + ox, y0 + oy);
            if px < 0 || py < 0 || px >= overlay.width as i32 || py >= overlay.height as i32 {
                continue;
            }
            let pixel = overlay.pixel(px as u32, py as u32);
            let alpha = pixel.a as f32 / 255.0;
            acc[0] += pixel.r as f32 * alpha * weight;
            acc[1] += pixel.g as f32 * alpha * weight;
            acc[2] += pixel.b as f32 * alpha * weight;
            acc[3] += pixel.a as f32 * weight;
        }
        acc
    };
    for y in (center.y as i32 - reach)..=(center.y as i32 + reach) {
        for x in (center.x as i32 - reach)..=(center.x as i32 + reach) {
            if x < 0 || y < 0 || x >= canvas.width as i32 || y >= canvas.height as i32 {
                continue;
            }
            // Supersample 2x2 sub-piksel agar rotasi sudut
            // sembarang tidak bergerigi.
            let mut acc = [0.0f32; 4];
            for sub_y in [-0.25f32, 0.25] {
                for sub_x in [-0.25f32, 0.25] {
                    let dx = x as f32 + sub_x - center.x;
                    let dy = y as f32 + sub_y - center.y;
                    let source_x = center.x + dx * cos + dy * sin - bounds.x;
                    let source_y = center.y - dx * sin + dy * cos - bounds.y;
                    let sampled = sample(source_x, source_y);
                    for channel in 0..4 {
                        acc[channel] += sampled[channel] / 4.0;
                    }
                }
            }
            let alpha = acc[3].round().clamp(0.0, 255.0) as u8;
            if alpha == 0 {
                continue;
            }
            let unpremultiply = |value: f32| -> u8 {
                if acc[3] <= 0.0 {
                    0
                } else {
                    (value * 255.0 / acc[3]).round().clamp(0.0, 255.0) as u8
                }
            };
            canvas.blend_pixel(
                x,
                y,
                Color::rgba(
                    unpremultiply(acc[0]),
                    unpremultiply(acc[1]),
                    unpremultiply(acc[2]),
                    alpha,
                ),
            );
        }
    }
}

fn draw_object(canvas: &mut Canvas, object: &EditorObject, rasterizer: Option<TextRasterizer>) {
    let color = object.color;
    let thickness = object.thickness;
    match &object.shape {
        Shape::Line { from, to } => canvas.draw_line(*from, *to, thickness, color),
        Shape::Arrow { from, to } => {
            canvas.draw_line(*from, *to, thickness, color);
            let angle = (to.y - from.y).atan2(to.x - from.x);
            let head = (thickness * 4.0).clamp(8.0, 48.0);
            for spread in [2.65f32, -2.65] {
                let end = Point::new(
                    to.x + head * (angle + spread).cos(),
                    to.y + head * (angle + spread).sin(),
                );
                canvas.draw_line(*to, end, thickness, color);
            }
        }
        Shape::Rectangle { rect, filled } => {
            if *filled {
                canvas.fill_rect(*rect, color);
            } else {
                let r = rect.normalized();
                let corners = [
                    Point::new(r.x, r.y),
                    Point::new(r.right(), r.y),
                    Point::new(r.right(), r.bottom()),
                    Point::new(r.x, r.bottom()),
                ];
                for i in 0..4 {
                    canvas.draw_line(corners[i], corners[(i + 1) % 4], thickness, color);
                }
            }
        }
        Shape::Ellipse { rect, filled } => {
            let r = rect.normalized();
            let center = r.center();
            let rx = (r.width / 2.0).max(0.5);
            let ry = (r.height / 2.0).max(0.5);
            if *filled {
                let x0 = r.x.floor() as i32;
                let x1 = r.right().ceil() as i32;
                let y0 = r.y.floor() as i32;
                let y1 = r.bottom().ceil() as i32;
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        let nx = (x as f32 - center.x) / rx;
                        let ny = (y as f32 - center.y) / ry;
                        if nx * nx + ny * ny <= 1.0 {
                            canvas.blend_pixel(x, y, color);
                        }
                    }
                }
            } else {
                let circumference = std::f32::consts::PI * (rx + ry);
                let steps = (circumference * 2.0).ceil().max(16.0) as u32;
                let mut previous: Option<Point> = None;
                for i in 0..=steps {
                    let t = i as f32 / steps as f32 * std::f32::consts::TAU;
                    let p = Point::new(center.x + rx * t.cos(), center.y + ry * t.sin());
                    if let Some(prev) = previous {
                        canvas.draw_line(prev, p, thickness, color);
                    }
                    previous = Some(p);
                }
            }
        }
        Shape::Pen { points } => canvas.draw_polyline(points, thickness, color),
        Shape::Highlighter { points } => {
            // Force translucency so underlying text stays readable.
            let translucent = color.with_alpha(color.a.min(96));
            canvas.draw_polyline(points, thickness.max(6.0), translucent);
        }
        Shape::Text {
            position,
            text,
            font_size,
            background,
            style,
        } => {
            // Latar, perataan multi-baris, bayangan, stroke,
            // bold/italic (di mask font), underline: satu jalur
            // mask anti-alias untuk ekspor sesuai preview.
            draw_styled_text(
                canvas,
                *position,
                text,
                *font_size,
                color,
                *style,
                *background,
                rasterizer,
            );
        }
        Shape::Stamp {
            center,
            radius,
            kind,
        } => draw_stamp(canvas, *center, *radius, *kind, color, thickness),
        Shape::NumberedStep {
            center,
            radius,
            number,
        } => {
            canvas.stamp(*center, *radius, color);
            // White ring for contrast on busy screenshots.
            let ring_steps = 64;
            let mut previous: Option<Point> = None;
            for i in 0..=ring_steps {
                let t = i as f32 / ring_steps as f32 * std::f32::consts::TAU;
                let p = Point::new(center.x + radius * t.cos(), center.y + radius * t.sin());
                if let Some(prev) = previous {
                    canvas.draw_line(prev, p, 2.0, Color::WHITE);
                }
                previous = Some(p);
            }
            let label = number.to_string();
            let font_size = (radius * 1.1).max(7.0);
            let luminance =
                0.299 * color.r as f32 + 0.587 * color.g as f32 + 0.114 * color.b as f32;
            let fg = if luminance > 150.0 {
                Color::BLACK
            } else {
                Color::WHITE
            };
            let masks = rasterize_line(&label, font_size, TextStyle::default(), rasterizer);
            let advance: f32 = masks.iter().map(|mask| mask.advance).sum();
            let mut cursor = center.x - advance / 2.0;
            for mask in &masks {
                composite_text_mask(
                    canvas,
                    mask,
                    Point::new(cursor, center.y - font_size * 0.51),
                    fg,
                );
                cursor += mask.advance;
            }
        }
        Shape::Blur { rect, radius } => blur_region(canvas, *rect, *radius),
        Shape::Pixelate { rect, block_size } => pixelate_region(canvas, *rect, *block_size),
    }
}

fn clamped_region(canvas: &Canvas, rect: RectF) -> Option<(i32, i32, i32, i32)> {
    let r = rect.normalized();
    let x0 = (r.x.floor() as i32).clamp(0, canvas.width as i32);
    let y0 = (r.y.floor() as i32).clamp(0, canvas.height as i32);
    let x1 = (r.right().ceil() as i32).clamp(0, canvas.width as i32);
    let y1 = (r.bottom().ceil() as i32).clamp(0, canvas.height as i32);
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

/// Strong multi-pass box blur over a region (for hiding sensitive data).
///
/// S7: separable sliding-window box blur. The old `(2r+1)^2` kernel cloned
/// the whole canvas three times and froze the UI thread on large regions;
/// this is O(region) per pass with one small region buffer, and large
/// radii additionally downscale first (detail is destroyed either way,
/// which is the point of the tool).
fn blur_region(canvas: &mut Canvas, rect: RectF, radius: u32) {
    let Some((x0, y0, x1, y1)) = clamped_region(canvas, rect) else {
        return;
    };
    let radius = radius.clamp(1, 64) as i32;
    let width = (x1 - x0) as usize;
    let height = (y1 - y0) as usize;
    // Work buffer: region plus a radius-wide margin of real pixels so the
    // edges blur against their surroundings, not against a hard border.
    let mx0 = (x0 - radius).max(0);
    let my0 = (y0 - radius).max(0);
    let mx1 = (x1 + radius).min(canvas.width as i32);
    let my1 = (y1 + radius).min(canvas.height as i32);
    let mw = (mx1 - mx0) as usize;
    let mh = (my1 - my0) as usize;
    let mut buf = vec![[0u8; 4]; mw * mh];
    for y in 0..mh {
        for x in 0..mw {
            let idx = ((my0 as usize + y) * canvas.width as usize + (mx0 as usize + x)) * 4;
            buf[y * mw + x] = [
                canvas.pixels[idx],
                canvas.pixels[idx + 1],
                canvas.pixels[idx + 2],
                canvas.pixels[idx + 3],
            ];
        }
    }
    // Downscale-blur for big radii: shrink by `factor`, blur there with a
    // small radius, then expand back. Same visual destruction, far less work.
    // Downscale juga mengikuti LUAS area (RC7 Tahap 4): blur
    // radius kecil di area 4K tetap berat di CPU lama, padahal
    // detail memang dihancurkan. Area >2 MP -> /4, >0,5 MP -> /2.
    let area = width.saturating_mul(height);
    let factor = if radius >= 24 || area > 2_000_000 {
        4usize
    } else if radius >= 12 || area > 500_000 {
        2
    } else {
        1
    };
    let (mut work, ww, wh) = if factor > 1 {
        let sw = mw.div_ceil(factor);
        let sh = mh.div_ceil(factor);
        let mut small = vec![[0u8; 4]; sw * sh];
        for sy in 0..sh {
            for sx in 0..sw {
                let mut sum = [0u32; 4];
                let mut count = 0u32;
                for dy in 0..factor {
                    for dx in 0..factor {
                        let (px, py) = (sx * factor + dx, sy * factor + dy);
                        if px < mw && py < mh {
                            let p = buf[py * mw + px];
                            for c in 0..4 {
                                sum[c] += p[c] as u32;
                            }
                            count += 1;
                        }
                    }
                }
                small[sy * sw + sx] = [
                    (sum[0] / count) as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                    (sum[3] / count) as u8,
                ];
            }
        }
        (small, sw, sh)
    } else {
        (buf, mw, mh)
    };
    let small_radius = ((radius as usize) / factor).max(1);
    // Three separable passes approximate a gaussian.
    for _ in 0..3 {
        work = box_blur_axis(&work, ww, wh, small_radius, true);
        work = box_blur_axis(&work, ww, wh, small_radius, false);
    }
    // Write the region back (nearest-neighbour expand when downscaled;
    // the blur already removed the detail nearest would alias).
    for y in 0..height {
        for x in 0..width {
            let bx = ((x0 - mx0) as usize + x) / factor;
            let by = ((y0 - my0) as usize + y) / factor;
            let p = work[by.min(wh - 1) * ww + bx.min(ww - 1)];
            canvas.set_pixel(
                x0 + x as i32,
                y0 + y as i32,
                Color::rgba(p[0], p[1], p[2], p[3]),
            );
        }
    }
}

/// One sliding-window box-blur pass along one axis: O(w*h) regardless of
/// radius, edge-clamped. This replaces the old quadratic kernel (S7).
fn box_blur_axis(
    src: &[[u8; 4]],
    width: usize,
    height: usize,
    radius: usize,
    horizontal: bool,
) -> Vec<[u8; 4]> {
    let mut dst = vec![[0u8; 4]; width * height];
    let window = (radius * 2 + 1) as u32;
    let lines = if horizontal { height } else { width };
    let length = if horizontal { width } else { height };
    let at = |line: usize, pos: i32| -> [u8; 4] {
        let pos = pos.clamp(0, length as i32 - 1) as usize;
        if horizontal {
            src[line * width + pos]
        } else {
            src[pos * width + line]
        }
    };
    for line in 0..lines {
        let mut sum = [0u32; 4];
        for offset in -(radius as i32)..=(radius as i32) {
            let p = at(line, offset);
            for c in 0..4 {
                sum[c] += p[c] as u32;
            }
        }
        for pos in 0..length {
            let avg = [
                (sum[0] / window) as u8,
                (sum[1] / window) as u8,
                (sum[2] / window) as u8,
                (sum[3] / window) as u8,
            ];
            if horizontal {
                dst[line * width + pos] = avg;
            } else {
                dst[pos * width + line] = avg;
            }
            let leaving = at(line, pos as i32 - radius as i32);
            let entering = at(line, pos as i32 + radius as i32 + 1);
            for c in 0..4 {
                sum[c] = sum[c] - leaving[c] as u32 + entering[c] as u32;
            }
        }
    }
    dst
}

/// Pixelate a region into solid averaged blocks.
fn pixelate_region(canvas: &mut Canvas, rect: RectF, block_size: u32) {
    let Some((x0, y0, x1, y1)) = clamped_region(canvas, rect) else {
        return;
    };
    let block = block_size.clamp(2, 128) as i32;
    let source = canvas.pixels.clone();
    let mut by = y0;
    while by < y1 {
        let mut bx = x0;
        while bx < x1 {
            let ex = (bx + block).min(x1);
            let ey = (by + block).min(y1);
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for y in by..ey {
                for x in bx..ex {
                    let idx = (y as usize * canvas.width as usize + x as usize) * 4;
                    for c in 0..4 {
                        sum[c] += source[idx + c] as u32;
                    }
                    count += 1;
                }
            }
            let avg = Color::rgba(
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
                (sum[3] / count) as u8,
            );
            for y in by..ey {
                for x in bx..ex {
                    canvas.set_pixel(x, y, avg);
                }
            }
            bx += block;
        }
        by += block;
    }
}

// ---------------------------------------------------------------------------
// Rasterizer teks vektor fallback (anti-alias, murni Rust).
//
// Dipakai bila rasterizer platform (GDI font sistem di Windows)
// tidak tersedia/gagal, dan di jalur non-Windows/test. Glyph
// adalah garis tengah (stroke) vektor pada kotak 6x10: garis
// dasar y=8,2, tinggi kapital y=1,0, tinggi-x y=3,4, descender
// y=10. Coverage tiap piksel dihitung analitik dari jarak ke
// segmen terdekat, jadi tepi selalu bergradasi (tidak ada blok
// 3x5 lama yang membuat huruf kecil jadi kapital dan rotasi
// bergerigi). Huruf beraksen Latin dasar dipetakan ke huruf
// dasarnya; karakter tak dikenal menjadi kotak berongga.
// ---------------------------------------------------------------------------

/// Rasterisasi satu baris teks menjadi mask coverage anti-alias.
pub fn rasterize_text_fallback(request: &TextRasterRequest<'_>) -> Option<TextMask> {
    let font_size = request.font_size.clamp(1.0, 400.0);
    let advance_of = |ch: char| -> f32 {
        match request.family {
            FontFamily::Mono => font_size * 0.62,
            FontFamily::Serif => char_advance_factor(ch) * font_size * 1.03,
            FontFamily::Sans => char_advance_factor(ch) * font_size,
        }
    };
    let advance: f32 = request.text.chars().map(advance_of).sum();
    let pad = (font_size * 0.20).ceil() + 2.0;
    let width = (advance + pad * 2.0).ceil().clamp(1.0, 20000.0) as u32;
    let height = (font_size * 1.18 + pad * 2.0).ceil().clamp(1.0, 2000.0) as u32;
    let mut coverage = vec![0u8; width as usize * height as usize];
    let stroke_width = font_size
        * match (request.family, request.bold) {
            (_, true) => 0.165,
            (FontFamily::Serif, false) => 0.098,
            _ => 0.108,
        };
    let half = (stroke_width / 2.0).max(0.45);
    let baseline = pad + font_size * 0.82;
    let mut cursor = pad;
    for ch in request.text.chars() {
        let char_advance = advance_of(ch);
        let glyph_width = (char_advance - font_size * 0.08).max(font_size * 0.10);
        let left = cursor + font_size * 0.04;
        for stroke in glyph_strokes(ch) {
            let points: Vec<Point> = stroke
                .split_whitespace()
                .filter_map(|pair| {
                    let (x, y) = pair.split_once(',')?;
                    let gx: f32 = x.parse().ok()?;
                    let gy: f32 = y.parse().ok()?;
                    let px = left + gx / 6.0 * glyph_width;
                    let py = pad + gy / 10.0 * font_size;
                    // Italic: geser miring terhadap garis dasar.
                    let px = if request.italic {
                        px + (baseline - py) * 0.18
                    } else {
                        px
                    };
                    Some(Point::new(px, py))
                })
                .collect();
            if points.len() == 1 {
                paint_segment(&mut coverage, width, height, points[0], points[0], half);
            }
            for pair in points.windows(2) {
                paint_segment(&mut coverage, width, height, pair[0], pair[1], half);
            }
        }
        cursor += char_advance;
    }
    Some(TextMask {
        width,
        height,
        coverage,
        origin: Point::new(pad, pad),
        advance,
    })
}

/// Cat coverage satu segmen: hanya piksel dalam kotak segmen
/// diperluas setengah lebar gores + 1 yang dihitung jaraknya.
fn paint_segment(coverage: &mut [u8], width: u32, height: u32, from: Point, to: Point, half: f32) {
    let reach = half + 1.0;
    let x0 = ((from.x.min(to.x) - reach).floor() as i32).max(0);
    let x1 = ((from.x.max(to.x) + reach).ceil() as i32).min(width as i32 - 1);
    let y0 = ((from.y.min(to.y) - reach).floor() as i32).max(0);
    let y1 = ((from.y.max(to.y) + reach).ceil() as i32).min(height as i32 - 1);
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let length_sq = dx * dx + dy * dy;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let t = if length_sq <= f32::EPSILON {
                0.0
            } else {
                (((px - from.x) * dx + (py - from.y) * dy) / length_sq).clamp(0.0, 1.0)
            };
            let nearest_x = from.x + dx * t;
            let nearest_y = from.y + dy * t;
            let dist = ((px - nearest_x).powi(2) + (py - nearest_y).powi(2)).sqrt();
            let value = ((half + 0.5 - dist).clamp(0.0, 1.0) * 255.0).round() as u8;
            let index = y as usize * width as usize + x as usize;
            if let Some(slot) = coverage.get_mut(index)
                && value > *slot
            {
                *slot = value;
            }
        }
    }
}

/// Huruf dasar untuk aksen Latin umum; karakter lain apa adanya.
fn base_letter(ch: char) -> char {
    match ch {
        'à'..='å' => 'a',
        'À'..='Å' => 'A',
        'è'..='ë' => 'e',
        'È'..='Ë' => 'E',
        'ì'..='ï' => 'i',
        'Ì'..='Ï' => 'I',
        'ò'..='ö' => 'o',
        'Ò'..='Ö' => 'O',
        'ù'..='ü' => 'u',
        'Ù'..='Ü' => 'U',
        'ý' | 'ÿ' => 'y',
        'Ý' => 'Y',
        'ñ' => 'n',
        'Ñ' => 'N',
        'ç' => 'c',
        'Ç' => 'C',
        '‘' | '’' => '\'',
        '“' | '”' => '"',
        '–' | '—' => '-',
        _ => ch,
    }
}

/// Garis tengah glyph pada kotak 6x10 (lihat kepala bagian).
/// Tiap string satu gores: titik `x,y` dipisah spasi.
fn glyph_strokes(ch: char) -> &'static [&'static str] {
    match base_letter(ch) {
        'A' => &["0,8.2 3,1 6,8.2", "1.4,5.6 4.6,5.6"],
        'B' => &[
            "0.6,1 0.6,8.2",
            "0.6,1 3.6,1 5,2.2 5,3.4 3.6,4.6 0.6,4.6",
            "3.6,4.6 5.4,5.6 5.4,7 3.8,8.2 0.6,8.2",
        ],
        'C' => &["5.4,2.4 4,1 2,1 0.6,2.6 0.6,6.6 2,8.2 4,8.2 5.4,6.8"],
        'D' => &["0.6,1 0.6,8.2", "0.6,1 3.2,1 5.4,3 5.4,6.2 3.2,8.2 0.6,8.2"],
        'E' => &["5.2,1 0.6,1 0.6,8.2 5.2,8.2", "0.6,4.6 4.2,4.6"],
        'F' => &["5.2,1 0.6,1 0.6,8.2", "0.6,4.4 4,4.4"],
        'G' => &["5.4,2.4 4,1 2,1 0.6,2.8 0.6,6.4 2,8.2 4.2,8.2 5.6,6.8 5.6,5 3.4,5"],
        'H' => &["0.6,1 0.6,8.2", "5.4,1 5.4,8.2", "0.6,4.6 5.4,4.6"],
        'I' => &["3,1 3,8.2", "1.2,1 4.8,1", "1.2,8.2 4.8,8.2"],
        'J' => &["3,1 5.6,1", "5,1 5,6.8 3.8,8.2 1.6,8.2 0.6,6.8"],
        'K' => &["0.6,1 0.6,8.2", "5.2,1 0.8,4.8", "1.8,3.8 5.4,8.2"],
        'L' => &["0.6,1 0.6,8.2 5.2,8.2"],
        'M' => &["0.4,8.2 0.4,1 3,4.6 5.6,1 5.6,8.2"],
        'N' => &["0.6,8.2 0.6,1 5.4,8.2 5.4,1"],
        'O' | '0' => &["3,1 5,1.8 5.7,4.6 5,7.4 3,8.2 1,7.4 0.3,4.6 1,1.8 3,1"],
        'P' => &["0.6,8.2 0.6,1 3.8,1 5.4,2.4 5.4,3.8 3.8,5 0.6,5"],
        'Q' => &[
            "3,1 5,1.8 5.7,4.6 5,7.4 3,8.2 1,7.4 0.3,4.6 1,1.8 3,1",
            "3.8,6.2 5.8,8.6",
        ],
        'R' => &[
            "0.6,8.2 0.6,1 3.8,1 5.4,2.4 5.4,3.8 3.8,5 0.6,5",
            "3.4,5 5.6,8.2",
        ],
        'S' => &["5.2,2.2 3.8,1 1.8,1 0.7,2.4 1.2,4 4.8,5.2 5.3,6.8 4,8.2 1.8,8.2 0.6,7"],
        'T' => &["0.4,1 5.6,1", "3,1 3,8.2"],
        'U' => &["0.6,1 0.6,6.4 1.8,8.2 4.2,8.2 5.4,6.4 5.4,1"],
        'V' => &["0.4,1 3,8.2 5.6,1"],
        'W' => &["0.2,1 1.4,8.2 3,3.4 4.6,8.2 5.8,1"],
        'X' => &["0.6,1 5.4,8.2", "5.4,1 0.6,8.2"],
        'Y' => &["0.4,1 3,4.4 5.6,1", "3,4.4 3,8.2"],
        'Z' => &["0.6,1 5.4,1 0.6,8.2 5.4,8.2"],
        'a' => &[
            "5.2,3.4 5.2,8.2",
            "5.2,4.6 3.8,3.4 1.8,3.4 0.7,5 0.7,6.8 1.8,8.2 3.8,8.2 5.2,6.8",
        ],
        'b' => &[
            "0.8,1 0.8,8.2",
            "0.8,4.8 2.4,3.4 4.2,3.4 5.4,5 5.4,6.8 4.2,8.2 2.2,8.2 0.8,7",
        ],
        'c' => &["5.2,4.4 3.8,3.4 1.9,3.4 0.7,5 0.7,6.8 1.9,8.2 3.8,8.2 5.2,7.2"],
        'd' => &[
            "5.2,1 5.2,8.2",
            "5.2,4.8 3.8,3.4 1.8,3.4 0.6,5 0.6,6.8 1.8,8.2 3.8,8.2 5.2,7",
        ],
        'e' => &["0.7,5.6 5.3,5.6 5.3,4.6 4,3.4 2,3.4 0.7,5 0.7,6.8 2,8.2 4,8.2 5.3,7"],
        'f' => &["5,1.6 3.8,1 2.4,1.8 2.4,8.2", "1,3.8 4.2,3.8"],
        'g' => &[
            "5.2,3.4 5.2,8.6 4,10 1.8,10 0.8,8.8",
            "5.2,4.6 3.8,3.4 1.8,3.4 0.7,5 0.7,6.8 1.8,8.2 3.8,8.2 5.2,6.8",
        ],
        'h' => &["0.8,1 0.8,8.2", "0.8,4.8 2.4,3.4 4.2,3.4 5.2,4.8 5.2,8.2"],
        'i' => &["3,3.4 3,8.2", "3,1.6"],
        'j' => &["4,3.4 4,8.6 2.8,10 1,9.6", "4,1.6"],
        'k' => &["0.8,1 0.8,8.2", "5,3.4 1,6", "2,5 5.2,8.2"],
        'l' => &["3,1 3,8.2"],
        'm' => &[
            "0.6,3.4 0.6,8.2",
            "0.6,4.6 1.8,3.4 3,4.2 3,8.2",
            "3,4.6 4.2,3.4 5.4,4.2 5.4,8.2",
        ],
        'n' => &["0.8,3.4 0.8,8.2", "0.8,4.8 2.4,3.4 4.2,3.4 5.2,4.8 5.2,8.2"],
        'o' => &["3,3.4 5,4.2 5.4,5.8 5,7.4 3,8.2 1,7.4 0.6,5.8 1,4.2 3,3.4"],
        'p' => &[
            "0.8,3.4 0.8,10",
            "0.8,4.6 2.4,3.4 4.2,3.4 5.4,5 5.4,6.8 4.2,8.2 2.2,8.2 0.8,7",
        ],
        'q' => &[
            "5.2,3.4 5.2,10",
            "5.2,4.6 3.8,3.4 1.8,3.4 0.6,5 0.6,6.8 1.8,8.2 3.8,8.2 5.2,7",
        ],
        'r' => &["0.8,3.4 0.8,8.2", "0.8,4.8 2.2,3.4 4,3.4 5.2,4.4"],
        's' => &["5,4.2 3.8,3.4 1.8,3.4 0.8,4.6 1.4,5.8 4.6,6.4 5.2,7.2 4,8.2 1.8,8.2 0.7,7.4"],
        't' => &["3,1.8 3,7 4,8.2 5.2,8", "1.2,3.8 4.8,3.8"],
        'u' => &["0.8,3.4 0.8,6.8 2,8.2 4,8.2 5.2,7 5.2,3.4", "5.2,7 5.2,8.2"],
        'v' => &["0.6,3.4 3,8.2 5.4,3.4"],
        'w' => &["0.2,3.4 1.4,8.2 3,4.8 4.6,8.2 5.8,3.4"],
        'x' => &["0.8,3.4 5.2,8.2", "5.2,3.4 0.8,8.2"],
        'y' => &["0.6,3.4 3,6.4 5.4,3.4", "3,6.4 2.2,9.4 1,10"],
        'z' => &["0.8,3.4 5.2,3.4 0.8,8.2 5.2,8.2"],
        '1' => &["1.8,2.4 3.4,1 3.4,8.2", "1.6,8.2 5,8.2"],
        '2' => &["1,2.4 2.2,1 4.2,1 5.2,2.6 5,4.2 0.8,8.2 5.4,8.2"],
        '3' => &[
            "1,1.8 3,1 4.6,1.8 4.6,3.4 3.2,4.6 1.8,4.6",
            "3.2,4.6 4.8,5.6 4.8,7 3.4,8.2 1.4,8.2 0.8,7",
        ],
        '4' => &["4.2,8.2 4.2,1 0.6,5.8 5.6,5.8"],
        '5' => &["5.2,1 1,1 0.9,4.2 3.4,3.8 5,5 5,6.8 3.6,8.2 1.4,8.2 0.7,7"],
        '6' => &["5,2 3.4,1 1.6,2.4 0.8,5.4 1.4,7.4 3,8.2 4.6,7.6 5.2,5.8 4,4.4 2,4.6 0.9,5.8"],
        '7' => &["0.7,1 5.4,1 3,8.2"],
        '8' => &[
            "3,1 4.8,1.8 4.6,3.6 3,4.6 1.4,3.6 1.2,1.8 3,1",
            "3,4.6 5.2,5.6 5,7.4 3,8.2 1,7.4 0.8,5.6 3,4.6",
        ],
        '9' => &["1,7.2 2.6,8.2 4.4,6.8 5.2,3.8 4.6,1.8 3,1 1.4,1.6 0.8,3.4 2,4.8 4,4.6 5.1,3.4"],
        ' ' => &[],
        '.' => &["3,8"],
        ',' => &["3.4,7.6 2.6,9"],
        ':' => &["3,3.6", "3,7.4"],
        ';' => &["3,3.6", "3.4,7.6 2.6,9"],
        '!' => &["3,1 3,5.8", "3,8"],
        '?' => &["1,2.2 2.4,1 4.2,1.4 4.8,3 3,4.8 3,6", "3,8"],
        '-' => &["1,4.8 5,4.8"],
        '_' => &["0.6,9.2 5.4,9.2"],
        '/' => &["5,1 1,8.6"],
        '\\' => &["1,1 5,8.6"],
        '(' => &["4.4,1 2.4,3 2.4,6.4 4.4,8.6"],
        ')' => &["1.6,1 3.6,3 3.6,6.4 1.6,8.6"],
        '[' => &["4.6,1 2,1 2,8.6 4.6,8.6"],
        ']' => &["1.4,1 4,1 4,8.6 1.4,8.6"],
        '{' => &["4.6,1 3,1.6 3,3.8 1.8,4.8 3,5.8 3,8 4.6,8.6"],
        '}' => &["1.4,1 3,1.6 3,3.8 4.2,4.8 3,5.8 3,8 1.4,8.6"],
        '+' => &["3,2.6 3,7", "1,4.8 5,4.8"],
        '=' => &["1,3.8 5,3.8", "1,6 5,6"],
        '%' => &[
            "1.6,1.4 3,2 3,3.6 1.6,4.2 0.4,3.4 0.6,2 1.6,1.4",
            "5.2,1 1,8.6",
            "4.4,5.4 5.8,6 5.8,7.6 4.4,8.2 3.2,7.4 3.4,6 4.4,5.4",
        ],
        '@' => &[
            "4.6,6.8 3.4,8.2 1.6,7.6 0.6,5.4 1.4,2.6 3.4,1.4 5.2,2.6 5.4,5.4 4.4,6.8",
            "3.4,3.4 2.2,4 2.2,6 3.4,6.6 4.4,5.8 4.4,3.6",
        ],
        '#' => &[
            "2.2,1 1.6,8.6",
            "4.6,1 4,8.6",
            "0.6,3.6 5.6,3.6",
            "0.4,6.2 5.4,6.2",
        ],
        '*' => &["3,1.8 3,6.4", "1,3 5,5.2", "5,3 1,5.2"],
        '\'' => &["3,1 2.6,2.8"],
        '"' => &["2,1 1.7,2.8", "4.2,1 3.9,2.8"],
        '<' => &["5,2 1,4.8 5,7.6"],
        '>' => &["1,2 5,4.8 1,7.6"],
        '&' => &["5.2,8.2 1.6,4.4 1,2.4 2.2,1.2 3.8,2 3.4,3.8 0.8,6.4 1.4,8.2 3.4,8.2 5.2,6.4"],
        '$' => &[
            "5.2,2.2 3.8,1 1.8,1 0.7,2.4 1.2,4 4.8,5.2 5.3,6.8 4,8.2 1.8,8.2 0.6,7",
            "3,0.4 3,8.8",
        ],
        '°' => &["3,1.2 4.4,1.8 4.4,3.2 3,3.8 1.6,3.2 1.6,1.8 3,1.2"],
        '•' | '·' => &["3,4.8"],
        '…' => &["1,8", "3,8", "5,8"],
        _ => &["0.8,1 5.2,1 5.2,8.2 0.8,8.2 0.8,1"],
    }
}

// ---------------------------------------------------------------------------
// Crop session (interactive crop state, pure logic for the UI overlay)
// ---------------------------------------------------------------------------

/// Aspect-ratio preset for the crop overlay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CropPreset {
    #[default]
    Free,
    Square,
    Wide16x9,
    Classic4x3,
    Portrait9x16,
}

impl CropPreset {
    pub const ALL: [Self; 5] = [
        Self::Free,
        Self::Square,
        Self::Wide16x9,
        Self::Classic4x3,
        Self::Portrait9x16,
    ];

    pub fn label(self) -> &'static str {
        self.label_lang("id")
    }

    pub fn label_lang(self, language: &str) -> &'static str {
        match self {
            Self::Free => crate::config::pick(language, "Bebas", "Free"),
            Self::Square => "1:1",
            Self::Wide16x9 => "16:9",
            Self::Classic4x3 => "4:3",
            Self::Portrait9x16 => "9:16",
        }
    }

    /// Width / height, or `None` for free-form.
    pub fn ratio(self) -> Option<f32> {
        match self {
            Self::Free => None,
            Self::Square => Some(1.0),
            Self::Wide16x9 => Some(16.0 / 9.0),
            Self::Classic4x3 => Some(4.0 / 3.0),
            Self::Portrait9x16 => Some(9.0 / 16.0),
        }
    }
}

/// One of the eight crop handles (4 corners + 4 edges).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl CropHandle {
    pub const ALL: [Self; 8] = [
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Right,
        Self::BottomRight,
        Self::Bottom,
        Self::BottomLeft,
        Self::Left,
    ];

    pub fn is_corner(self) -> bool {
        matches!(
            self,
            Self::TopLeft | Self::TopRight | Self::BottomRight | Self::BottomLeft
        )
    }

    /// Handle centre as a point on `rect` (base-image pixels).
    pub fn position(self, rect: RectF) -> Point {
        let (cx, cy) = (rect.center().x, rect.center().y);
        match self {
            Self::TopLeft => Point::new(rect.x, rect.y),
            Self::Top => Point::new(cx, rect.y),
            Self::TopRight => Point::new(rect.right(), rect.y),
            Self::Right => Point::new(rect.right(), cy),
            Self::BottomRight => Point::new(rect.right(), rect.bottom()),
            Self::Bottom => Point::new(cx, rect.bottom()),
            Self::BottomLeft => Point::new(rect.x, rect.bottom()),
            Self::Left => Point::new(rect.x, cy),
        }
    }
}

const MIN_CROP_SIZE: f32 = 8.0;

/// Interactive crop rectangle in base-image pixels. The UI overlay (dark
/// outside, handles, size label) is a view over this state; applying it goes
/// through [`EditorDocument::apply_crop_session`], so crop stays
/// non-destructive with undo/redo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropSession {
    bounds_width: f32,
    bounds_height: f32,
    rect: RectF,
    preset: CropPreset,
}

impl CropSession {
    /// Starts from the document's current crop, or the full frame.
    pub fn new(base_width: u32, base_height: u32, existing: Option<Rect>) -> Self {
        let rect = match existing {
            Some(crop) => RectF::new(
                crop.x as f32,
                crop.y as f32,
                crop.width as f32,
                crop.height as f32,
            ),
            None => RectF::new(0.0, 0.0, base_width as f32, base_height as f32),
        };
        Self {
            bounds_width: base_width.max(1) as f32,
            bounds_height: base_height.max(1) as f32,
            rect,
            preset: CropPreset::Free,
        }
    }

    pub fn rect(&self) -> RectF {
        self.rect
    }

    pub fn preset(&self) -> CropPreset {
        self.preset
    }

    /// Result size in whole pixels, for the "Hasil: W × H" label.
    pub fn dimensions(&self) -> (u32, u32) {
        let rect = self.result_rect();
        (rect.width, rect.height)
    }

    /// Ukuran hasil crop dalam ruang dokumen: rotasi 90/270
    /// menukar lebar dan tinggi, jadi label "Hasil: W x H"
    /// harus menukar pasangan ini juga (RC11).
    pub fn dimensions_for_rotation(&self, rotation: Rotation) -> (u32, u32) {
        let (width, height) = self.dimensions();
        if rotation.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// The crop rectangle to apply, rounded and clamped to the base image.
    pub fn result_rect(&self) -> Rect {
        let x = self.rect.x.round().clamp(0.0, self.bounds_width - 1.0) as i32;
        let y = self.rect.y.round().clamp(0.0, self.bounds_height - 1.0) as i32;
        let width = (self.rect.width.round() as u32)
            .max(1)
            .min(self.bounds_width as u32 - x as u32);
        let height = (self.rect.height.round() as u32)
            .max(1)
            .min(self.bounds_height as u32 - y as u32);
        Rect::new(x, y, width, height)
    }

    fn min_size(&self) -> f32 {
        MIN_CROP_SIZE.min(self.bounds_width).min(self.bounds_height)
    }

    fn clamp_inside(&mut self) {
        self.rect.width = self.rect.width.clamp(self.min_size(), self.bounds_width);
        self.rect.height = self.rect.height.clamp(self.min_size(), self.bounds_height);
        self.rect.x = self
            .rect
            .x
            .clamp(0.0, (self.bounds_width - self.rect.width).max(0.0));
        self.rect.y = self
            .rect
            .y
            .clamp(0.0, (self.bounds_height - self.rect.height).max(0.0));
    }

    /// Switches preset. With a ratio, the rect shrinks around its centre to
    /// the largest rect of that ratio fitting the current rect.
    pub fn set_preset(&mut self, preset: CropPreset) {
        self.preset = preset;
        if let Some(ratio) = preset.ratio() {
            let center = self.rect.center();
            let mut width = self.rect.width.min(self.rect.height * ratio);
            let mut height = width / ratio;
            if height > self.bounds_height {
                height = self.bounds_height;
                width = height * ratio;
            }
            if width > self.bounds_width {
                width = self.bounds_width;
                height = width / ratio;
            }
            self.rect = RectF::new(
                center.x - width / 2.0,
                center.y - height / 2.0,
                width,
                height,
            );
            self.clamp_inside();
        }
    }

    /// Dragging a fresh rectangle from `anchor` to `current` (press outside
    /// the current rect). A ratio preset keeps the ratio from the anchor.
    pub fn drag_new(&mut self, anchor: Point, current: Point) {
        let anchor = Point::new(
            anchor.x.clamp(0.0, self.bounds_width),
            anchor.y.clamp(0.0, self.bounds_height),
        );
        let current = Point::new(
            current.x.clamp(0.0, self.bounds_width),
            current.y.clamp(0.0, self.bounds_height),
        );
        match self.preset.ratio() {
            None => {
                self.rect = RectF::from_corners(anchor, current);
            }
            Some(ratio) => {
                let sign_x = if current.x >= anchor.x { 1.0 } else { -1.0 };
                let sign_y = if current.y >= anchor.y { 1.0 } else { -1.0 };
                let room_x = if sign_x > 0.0 {
                    self.bounds_width - anchor.x
                } else {
                    anchor.x
                };
                let room_y = if sign_y > 0.0 {
                    self.bounds_height - anchor.y
                } else {
                    anchor.y
                };
                let mut width = (current.x - anchor.x).abs().min(room_x);
                let mut height = width / ratio;
                if height > room_y {
                    height = room_y;
                    width = height * ratio;
                }
                width = width.max(self.min_size());
                height = (width / ratio).max(self.min_size() / ratio);
                self.rect = RectF::from_corners(
                    anchor,
                    Point::new(anchor.x + sign_x * width, anchor.y + sign_y * height),
                );
            }
        }
        self.clamp_inside();
    }

    /// Moves the whole rect (drag inside it), clamped to the base image.
    pub fn move_by(&mut self, dx: f32, dy: f32) {
        self.rect.x += dx;
        self.rect.y += dy;
        self.clamp_inside();
    }

    /// Drags one handle to `to` (base-image pixels). Ratio presets keep the
    /// ratio: corners anchor the opposite corner, edges keep the centre of
    /// the perpendicular axis.
    pub fn drag_handle(&mut self, handle: CropHandle, to: Point) {
        let min = self.min_size();
        let r = self.rect;
        match self.preset.ratio() {
            None => {
                let (mut left, mut top, mut right, mut bottom) = (r.x, r.y, r.right(), r.bottom());
                match handle {
                    CropHandle::TopLeft => {
                        left = to.x;
                        top = to.y;
                    }
                    CropHandle::Top => top = to.y,
                    CropHandle::TopRight => {
                        right = to.x;
                        top = to.y;
                    }
                    CropHandle::Right => right = to.x,
                    CropHandle::BottomRight => {
                        right = to.x;
                        bottom = to.y;
                    }
                    CropHandle::Bottom => bottom = to.y,
                    CropHandle::BottomLeft => {
                        left = to.x;
                        bottom = to.y;
                    }
                    CropHandle::Left => left = to.x,
                }
                left = left.clamp(0.0, right - min);
                right = right.clamp(left + min, self.bounds_width);
                top = top.clamp(0.0, bottom - min);
                bottom = bottom.clamp(top + min, self.bounds_height);
                self.rect = RectF::new(left, top, right - left, bottom - top);
            }
            Some(ratio) if handle.is_corner() => {
                // Anchor = opposite corner; size grows from there.
                let (anchor, sign_x, sign_y) = match handle {
                    CropHandle::TopLeft => (Point::new(r.right(), r.bottom()), -1.0, -1.0),
                    CropHandle::TopRight => (Point::new(r.x, r.bottom()), 1.0, -1.0),
                    CropHandle::BottomRight => (Point::new(r.x, r.y), 1.0, 1.0),
                    _ => (Point::new(r.right(), r.y), -1.0, 1.0),
                };
                let room_x = if sign_x > 0.0 {
                    self.bounds_width - anchor.x
                } else {
                    anchor.x
                };
                let room_y = if sign_y > 0.0 {
                    self.bounds_height - anchor.y
                } else {
                    anchor.y
                };
                let mut width = ((to.x - anchor.x) * sign_x).clamp(min, room_x.max(min));
                let mut height = width / ratio;
                if height > room_y {
                    height = room_y.max(min / ratio);
                    width = height * ratio;
                }
                self.rect = RectF::from_corners(
                    anchor,
                    Point::new(anchor.x + sign_x * width, anchor.y + sign_y * height),
                );
                self.clamp_inside();
            }
            Some(ratio) => {
                // Edge handle: dragged axis drives, other axis follows ratio
                // around its current centre.
                let center = r.center();
                let (mut width, mut height) = (r.width, r.height);
                match handle {
                    CropHandle::Left => width = (r.right() - to.x).clamp(min, r.right()),
                    CropHandle::Right => width = (to.x - r.x).clamp(min, self.bounds_width - r.x),
                    CropHandle::Top => height = (r.bottom() - to.y).clamp(min, r.bottom()),
                    CropHandle::Bottom => {
                        height = (to.y - r.y).clamp(min, self.bounds_height - r.y)
                    }
                    // Sudut ditangani cabang di atas; fallback aman
                    // tanpa panic bila enum bertambah (RC9).
                    _ => {}
                }
                if matches!(handle, CropHandle::Left | CropHandle::Right) {
                    height = width / ratio;
                    if height > self.bounds_height {
                        height = self.bounds_height;
                        width = height * ratio;
                    }
                    let x = if handle == CropHandle::Left {
                        r.right() - width
                    } else {
                        r.x
                    };
                    self.rect = RectF::new(x, center.y - height / 2.0, width, height);
                } else {
                    width = height * ratio;
                    if width > self.bounds_width {
                        width = self.bounds_width;
                        height = width / ratio;
                    }
                    let y = if handle == CropHandle::Top {
                        r.bottom() - height
                    } else {
                        r.y
                    };
                    self.rect = RectF::new(center.x - width / 2.0, y, width, height);
                }
                self.clamp_inside();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tools + settings (single source for new-object colour)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EditorTool {
    #[default]
    Select,
    Crop,
    Arrow,
    Line,
    Rectangle,
    Ellipse,
    Pen,
    Highlighter,
    Blur,
    Pixelate,
    Text,
    Number,
}

impl EditorTool {
    /// Label tooltip/sub-bar (ID default; EN via `label_lang`).
    pub fn label(self) -> &'static str {
        self.label_lang("id")
    }

    pub fn label_lang(self, language: &str) -> &'static str {
        let pick = |id: &'static str, en: &'static str| crate::config::pick(language, id, en);
        match self {
            Self::Select => pick("Pilih", "Select"),
            Self::Crop => pick("Crop / Potong", "Crop"),
            Self::Arrow => pick("Panah", "Arrow"),
            Self::Line => pick("Garis", "Line"),
            Self::Rectangle => pick("Kotak", "Rectangle"),
            Self::Ellipse => pick("Elips", "Ellipse"),
            Self::Pen => pick("Pena", "Pen"),
            Self::Highlighter => pick("Stabilo", "Highlighter"),
            Self::Blur => "Blur",
            Self::Pixelate => "Pixelate",
            Self::Text => pick("Teks", "Text"),
            Self::Number => pick("Nomor", "Number"),
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Select => "V",
            Self::Crop => "C",
            Self::Arrow => "A",
            Self::Line => "L",
            Self::Rectangle => "R",
            Self::Ellipse => "O",
            Self::Pen => "P",
            Self::Highlighter => "H",
            Self::Blur | Self::Pixelate => "B",
            Self::Text => "T",
            Self::Number => "N",
        }
    }
}

/// Settings for the NEXT object. `color` is the colour picker value; every
/// object created through here takes it, so a new object always matches the
/// picker (highlighter keeps the hue, alpha forced translucent).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSettings {
    pub color: Color,
    pub thickness: f32,
    pub filled: bool,
    pub font_size: f32,
    pub text: String,
    pub text_background: bool,
    pub text_style: TextStyle,
    pub text_bg_color: Color,
    pub blur_radius: u32,
    pub pixelate_block: u32,
    pub number_radius: f32,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            color: Color::rgb(239, 68, 68),
            thickness: 4.0,
            filled: false,
            font_size: 28.0,
            text: "Teks".to_string(),
            // RC10: latar teks default OFF (transparan), bukan
            // kotak putih paksa.
            text_background: false,
            text_style: TextStyle::default(),
            text_bg_color: Color::WHITE,
            blur_radius: 12,
            pixelate_block: 14,
            number_radius: 18.0,
        }
    }
}

impl ToolSettings {
    /// Colour a new object of `tool` gets: always the picker colour.
    pub fn color_for(&self, tool: EditorTool) -> Color {
        match tool {
            EditorTool::Highlighter => self.color.with_alpha(96),
            _ => self.color,
        }
    }

    fn thickness_for(&self, tool: EditorTool) -> f32 {
        match tool {
            EditorTool::Highlighter => self.thickness * 3.0,
            _ => self.thickness,
        }
    }

    /// Background chip behind text: white, or black when the picker colour
    /// itself is light (white text on a white chip would vanish).
    pub fn text_background_color(&self) -> Option<Color> {
        if !self.text_background {
            return None;
        }
        Some(self.text_bg_color)
    }

    /// Shape a drag from `start` to `end` creates, if the tool drags.
    /// RC12 RE: satu tempat yang membatasi geometri draf selama
    /// Ctrl ditahan. Garis dan panah diputar ke kelipatan 45 derajat
    /// dengan panjang tetap; kotak, elips, blur, dan piksel dipaksa
    /// sama sisi dengan arah yang dipertahankan. Alat lain tidak
    /// diubah: goresan tangan harus bebas.
    pub fn constrain_drag(tool: EditorTool, start: Point, end: Point, lock: bool) -> Point {
        if !lock {
            return end;
        }
        let (dx, dy) = (end.x - start.x, end.y - start.y);
        match tool {
            EditorTool::Line | EditorTool::Arrow => {
                let length = dx.hypot(dy);
                if length <= f32::EPSILON {
                    return end;
                }
                let step = std::f32::consts::FRAC_PI_4;
                let angle = (dy.atan2(dx) / step).round() * step;
                Point::new(
                    start.x + length * angle.cos(),
                    start.y + length * angle.sin(),
                )
            }
            EditorTool::Rectangle
            | EditorTool::Ellipse
            | EditorTool::Blur
            | EditorTool::Pixelate => {
                let size = dx.abs().max(dy.abs());
                Point::new(start.x + size.copysign(dx), start.y + size.copysign(dy))
            }
            _ => end,
        }
    }

    pub fn shape_for_drag(
        &self,
        tool: EditorTool,
        start: Point,
        end: Point,
        pen_points: &[Point],
    ) -> Option<Shape> {
        let rect = RectF::from_corners(start, end);
        match tool {
            EditorTool::Line => Some(Shape::Line {
                from: start,
                to: end,
            }),
            EditorTool::Arrow => Some(Shape::Arrow {
                from: start,
                to: end,
            }),
            EditorTool::Rectangle => Some(Shape::Rectangle {
                rect,
                filled: self.filled,
            }),
            EditorTool::Ellipse => Some(Shape::Ellipse {
                rect,
                filled: self.filled,
            }),
            EditorTool::Pen if pen_points.len() > 1 => Some(Shape::Pen {
                points: pen_points.to_vec(),
            }),
            EditorTool::Highlighter if pen_points.len() > 1 => Some(Shape::Highlighter {
                points: pen_points.to_vec(),
            }),
            EditorTool::Blur => Some(Shape::Blur {
                rect,
                radius: self.blur_radius,
            }),
            EditorTool::Pixelate => Some(Shape::Pixelate {
                rect,
                block_size: self.pixelate_block,
            }),
            _ => None,
        }
    }

    /// Finishes a drag: adds the object in the picker colour and selects it.
    /// Degenerate drags (a click with a shape tool) add nothing.
    pub fn add_drag_object(
        &self,
        document: &mut EditorDocument,
        tool: EditorTool,
        start: Point,
        end: Point,
        pen_points: &[Point],
    ) -> Option<ObjectId> {
        let shape = self.shape_for_drag(tool, start, end, pen_points)?;
        let bounds = shape.bounds();
        let is_pen = matches!(tool, EditorTool::Pen | EditorTool::Highlighter);
        if !is_pen && bounds.width < 2.0 && bounds.height < 2.0 {
            return None;
        }
        Some(document.add_object(shape, self.color_for(tool), self.thickness_for(tool)))
    }

    /// One click with the Text tool places a selected, immediately visible
    /// text box at `point`; the sub-bar input then edits it live and it can
    /// be dragged with the Select tool (or right away) before export.
    pub fn place_text(&self, document: &mut EditorDocument, point: Point) -> ObjectId {
        let text = if self.text.trim().is_empty() {
            "Teks".to_string()
        } else {
            self.text.clone()
        };
        document.add_object(
            Shape::Text {
                position: point,
                text,
                font_size: self.font_size,
                background: self.text_background_color(),
                style: self.text_style,
            },
            self.color,
            self.thickness,
        )
    }

    /// One click with the Number tool places the next numbered step.
    pub fn place_number(&self, document: &mut EditorDocument, point: Point) -> ObjectId {
        document.add_numbered_step(point, self.number_radius, self.color)
    }
}

// ---------------------------------------------------------------------------
// Save flow (pure logic; the native dialog lives in the UI layer)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveDecision {
    /// Show the native Save-As dialog and let the user pick the location.
    AskLocation,
    /// Write straight to the already-known path.
    WriteDirect,
}

/// "Selalu tanya lokasi" (default ON) plus explicit Save-As always ask;
/// plain Save writes directly only when the option is off AND a destination
/// is already known (a saved path, or the remembered last folder).
/// Cancelling the dialog is handled by the UI and is never an error nor a
/// reason to close the editor.
pub fn decide_save(
    always_ask_location: bool,
    has_known_destination: bool,
    save_as_requested: bool,
) -> SaveDecision {
    if save_as_requested || always_ask_location || !has_known_destination {
        SaveDecision::AskLocation
    } else {
        SaveDecision::WriteDirect
    }
}

/// Default file name with a WIB (UTC+7, no DST) timestamp, e.g.
/// `LukeCapture_2026-12-24_10-37-00.png`. Pure: the UI passes Unix seconds.
pub fn screenshot_filename_wib(unix_seconds: i64, extension: &str) -> String {
    let wib = unix_seconds + 7 * 3600;
    let days = wib.div_euclid(86_400);
    let secs = wib.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let ext = extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    format!(
        "LukeCapture_{year:04}-{month:02}-{day:02}_{:02}-{:02}-{:02}.{ext}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60,
    )
}

/// Days since 1970-01-01 -> (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Human size for the status bar estimate, Indonesian decimal comma.
pub fn format_bytes_id(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as u64)
    } else {
        let mb = bytes as f64 / (1024.0 * 1024.0);
        format!("{} MB", format!("{mb:.1}").replace('.', ","))
    }
}

/// Layout top-bar Editor (RC9 fix visual 1024px), murni dan
/// teruji tanpa egui. Lebar normal butuh ~1202 px isi; di
/// jendela 1024 px kelompok kanan (Salin/Simpan Sebagai/Simpan)
/// menimpa alat Teks/Number dan menutup Undo/Redo/Pin (temuan
/// screenshot CI 13-editor-1024x768). Di bawah kebutuhan normal
/// dipakai layout kompak: jarak 4 px, ikon alat 34 px, Crop
/// ikon saja tanpa label, tombol aksi lebih ramping. Semua
/// kontrol tetap terlihat tanpa overlap dan tanpa scroll pada
/// 1024 px, termasuk label hijau "✓ Tersalin!" yang lebih lebar.
/// ScrollArea horizontal hanya pengaman di bawah kebutuhan
/// kompak (jendela restore sangat kecil).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorTopBarLayout {
    pub compact: bool,
    pub spacing: f32,
    pub menu_width: f32,
    pub tool_width: f32,
    pub crop_width: f32,
    pub icon_width: f32,
    pub copy_width: f32,
    pub copy_copied_width: f32,
    pub save_as_width: f32,
    pub save_width: f32,
}

/// Lebar teks terukur untuk tombol aksi bar atas, dalam piksel.
/// Diisi dari galley egui pada frame berjalan; nol berarti belum
/// diukur dan lebar anggaran dipakai apa adanya.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TopBarLabelWidths {
    pub menu: f32,
    pub save: f32,
    pub save_as: f32,
    pub copy: f32,
    pub copied: f32,
}

/// Padding horizontal tombol aksi bar atas: 11 px per sisi.
pub const TOP_BAR_BUTTON_PADDING: f32 = 22.0;

impl EditorTopBarLayout {
    /// Naikkan anggaran lebar tombol aksi agar label terukur muat.
    /// Tombol hanya boleh membesar. Sebelum RC12 anggaran tetap
    /// `save_as_width = 134`, sehingga label yang lebih lebar
    /// tergambar keluar kotak pada jendela 992 px (`B18-N5`).
    pub fn widen_to_fit(&mut self, labels: TopBarLabelWidths) {
        let fit = |budget: f32, text: f32| -> f32 {
            if text <= 0.0 {
                budget
            } else {
                budget.max(text + TOP_BAR_BUTTON_PADDING)
            }
        };
        self.menu_width = fit(self.menu_width, labels.menu);
        self.save_width = fit(self.save_width, labels.save);
        self.save_as_width = fit(self.save_as_width, labels.save_as);
        self.copy_width = fit(self.copy_width, labels.copy);
        self.copy_copied_width = fit(self.copy_copied_width, labels.copied);
    }

    /// After `widen_to_fit`, shrink the flexible parts (spacing,
    /// then tool/icon buttons, never the measured action labels)
    /// until the bar fits `available_width`. At 992 px the real
    /// Indonesian labels widen the old compact layout past the
    /// 972 px content width and Save scrolled out of view; this
    /// keeps every control visible without overlap. Floors keep
    /// buttons clickable; below them the caller's ScrollArea is
    /// the last-resort safety net.
    pub fn shrink_to_fit(&mut self, available_width: f32) {
        let mut guard = 0;
        while self.required_content_width(true) > available_width && guard < 64 {
            guard += 1;
            if self.spacing > 3.0 {
                self.spacing = (self.spacing - 0.5).max(3.0);
            } else if self.tool_width > 24.0 || self.icon_width > 24.0 {
                self.tool_width = (self.tool_width - 1.0).max(24.0);
                if self.compact {
                    self.crop_width = self.tool_width;
                }
                self.icon_width = (self.icon_width - 1.0).max(24.0);
            } else {
                break;
            }
        }
    }
    /// Lebar isi yang dibutuhkan layout ini (di luar margin
    /// panel 10 px kiri/kanan). Susunan: Menu Utama, pemisah,
    /// 11 alat (Crop + 10 ikon), pemisah, Undo/Redo/Pin, lalu
    /// kelompok kanan Salin | Simpan Sebagai | Simpan.
    pub fn required_content_width(&self, copied_active: bool) -> f32 {
        let gap = self.spacing;
        let separator = gap + 2.0 + gap;
        let tools = self.crop_width + 10.0 * self.tool_width + 10.0 * gap;
        let icons = 3.0 * self.icon_width + 2.0 * gap;
        let copy = if copied_active {
            self.copy_copied_width
        } else {
            self.copy_width
        };
        let actions = copy + self.save_as_width + self.save_width + 2.0 * gap;
        self.menu_width + separator + tools + separator + icons + gap + actions
    }

    /// Pilih layout dari lebar isi panel yang tersedia.
    pub fn for_available_width(available_width: f32) -> Self {
        let normal = Self {
            compact: false,
            spacing: 8.0,
            menu_width: 128.0,
            tool_width: 38.0,
            crop_width: 92.0,
            icon_width: 38.0,
            copy_width: 88.0,
            copy_copied_width: 124.0,
            save_as_width: 140.0,
            save_width: 104.0,
        };
        if available_width >= normal.required_content_width(true) {
            return normal;
        }
        // 992 px window = 972 px content. The budgets below leave
        // headroom for the measured Indonesian labels ("Menu
        // Utama", "Simpan Sebagai", "Tersalin") that widen_to_fit
        // applies on top: tools/icons 28 px and 4 px spacing buy
        // the label width instead of scrolling Save off-screen.
        Self {
            compact: true,
            spacing: 4.0,
            menu_width: 104.0,
            tool_width: 28.0,
            crop_width: 28.0,
            icon_width: 28.0,
            copy_width: 72.0,
            copy_copied_width: 112.0,
            save_as_width: 140.0,
            save_width: 84.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Kebijakan sesi edit teks inline (RC8 2.1), murni dan teruji
/// multi-frame tanpa egui:
///
/// - Fokus diminta sampai BENAR-BENAR menetap (settled): fokus
///   teramati pada frame pointer sudah lepas dan tidak ada klik
///   selesai frame itu. Akar masalah RC9 (CI 51901898971, kotak
///   terbuka placeholder saja, ketikan tidak masuk): klik yang
///   menempatkan teks dimulai di kanvas, TextEdit lahir frame
///   press yang sama dan meminta fokus, lalu egui
///   (SurrenderFocusOn::Clicks) menyerahkan fokus itu pada frame
///   RELEASE karena klik selesai bukan di TextEdit (press-nya
///   milik kanvas, TextEdit tidak hovered selama pointer
///   ditahan). Kebijakan lama menganggap fokus frame press
///   sudah cukup dan tidak pernah meminta lagi, jadi ketikan
///   hilang permanen sampai klik kedua manual. Sekarang fokus
///   diminta ulang pada frame release itu juga (sesudah
///   penyerahan egui di dalam TextEdit) dan berhenti begitu
///   settled — tidak diulang tiap frame selama mengetik, jadi
///   kursor/seleksi tidak direset.
/// - Selama sesi aktif, shortcut huruf tunggal alat dan
///   Ctrl+S/Z/Y/C editor diblokir; hanya Ctrl+Enter/Esc yang
///   menyelesaikan sesi. Ketikan huruf adalah teks, bukan alat.
/// - Klik di dalam kotak edit tidak pernah menutup sesi; hanya
///   klik primer eksplisit di luar kotak yang menyelesaikannya,
///   dan itu pun ditekan 3 frame pertama sesi (RC9 1.1).
/// - `lost_focus()` semata tidak pernah menutup sesi (RC9 1.1):
///   kedip fokus di perangkat fisik bukan perintah selesai.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineTextPolicy {
    /// Fokus sudah teramati menetap (pointer lepas, tanpa klik
    /// selesai): tidak minta fokus lagi sesudah ini.
    focus_settled: bool,
    /// RC9 1.1: frame awal sesi di mana klik luar diabaikan.
    /// Klik yang menempatkan teks (press yang sama) dan gema
    /// fokus frame pertama tidak boleh langsung menutup sesi.
    suppress_outside_click_frames: u8,
}

impl InlineTextPolicy {
    /// Jumlah frame penekanan klik-luar di awal sesi (2-3 frame).
    pub const SUPPRESS_OUTSIDE_CLICK_FRAMES: u8 = 3;

    pub fn new() -> Self {
        Self {
            focus_settled: false,
            suppress_outside_click_frames: Self::SUPPRESS_OUTSIDE_CLICK_FRAMES,
        }
    }

    /// Minta fokus frame ini selama belum settled. Termasuk
    /// frame release klik penempatan: permintaan sesudah
    /// TextEdit digambar menimpa penyerahan fokus egui pada
    /// frame yang sama.
    pub fn needs_focus_request(&self) -> bool {
        !self.focus_settled
    }

    /// Minta fokus lagi sampai settled lagi bila fokus terbukti
    /// lepas di tengah sesi; sesi tetap lanjut. (Enter polos
    /// tidak lagi memakai ini: TextEdit multiline menjadikannya
    /// baris baru tanpa melepas fokus.)
    pub fn request_focus_again(&mut self) {
        self.focus_settled = false;
    }

    /// Catat hasil frame overlay. Settled hanya bila TextEdit
    /// berfokus DAN pointer tidak sedang ditahan / klik tidak
    /// baru selesai frame ini — fokus saat press ditahan belum
    /// bukti apa-apa, release sesudahnya yang menyerahkannya.
    pub fn note_focus_frame(&mut self, has_focus: bool, pointer_busy: bool) {
        if has_focus && !pointer_busy {
            self.focus_settled = true;
        }
    }

    pub fn focus_settled(&self) -> bool {
        self.focus_settled
    }

    /// Panggil sekali per frame overlay digambar: hitung mundur
    /// penekanan klik-luar awal sesi.
    pub fn tick_frame(&mut self) {
        self.suppress_outside_click_frames = self.suppress_outside_click_frames.saturating_sub(1);
    }

    pub fn suppressing_outside_click(&self) -> bool {
        self.suppress_outside_click_frames > 0
    }

    /// RC9 1.1: `lost_focus()` semata TIDAK pernah menutup sesi.
    /// Di perangkat fisik fokus egui bisa berkedip (Id berubah,
    /// klik penempatan, repaint) dan menutup sesi karena itu
    /// membuat kotak muncul-hilang. Sesi hanya selesai lewat
    /// klik primer eksplisit di luar kotak (setelah masa
    /// penekanan), Ctrl+Enter/Esc, ganti alat, Simpan, atau Salin.
    pub fn should_finish_on_focus_loss(&self, _lost_focus: bool) -> bool {
        false
    }

    /// Klik primer eksplisit di luar kotak menyelesaikan sesi,
    /// kecuali masih dalam frame penekanan awal sesi.
    pub fn should_finish_on_outside_click(&self, inside_edit_box: bool) -> bool {
        !inside_edit_box && !self.suppressing_outside_click()
    }

    /// Klik pointer pada posisi (x, y) terhadap kotak edit
    /// (min_x, min_y, max_x, max_y): di dalam = tetap mengedit.
    pub fn click_inside_edit_box(box_rect: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
        x >= box_rect.0 && x <= box_rect.2 && y >= box_rect.1 && y <= box_rect.3
    }

    /// Selama sesi inline aktif, semua shortcut editor selain
    /// penyelesaian sesi diblokir.
    pub fn editor_shortcut_blocked(inline_active: bool) -> bool {
        inline_active
    }
}

impl Default for InlineTextPolicy {
    fn default() -> Self {
        Self::new()
    }
}

/// Ukuran kotak edit teks inline (RC9, perbaikan visual):
/// kotak mengikuti isi teks, bukan perkiraan jumlah karakter.
///
/// Akar masalah screenshot CI run 51904046555 ("inlineinline",
/// "o inline" + "ne" di luar kotak): lebar lama dihitung dari
/// `jumlah_karakter * font * 0.62` lalu di-clamp 160..=520 dan
/// font overlay di-clamp maks 56, sedangkan preview objek di
/// kanvas memakai font sebenarnya (66 px pada zoom 237%) dan
/// tetap digambar di belakang TextEdit. Dua render teks yang
/// sama dengan ukuran berbeda = teks dobel yang menyembul di
/// kanan kotak, dan TextEdit singleline menggeser isinya
/// (scroll) alih-alih membesar. Kotak juga tidak pernah tumbuh
/// dari 160 px awal: `desired_width` TextEdit terpotong
/// `available_width` Area, yang max_rect-nya adalah ukuran
/// frame sebelumnya, jadi lebar yang diminta (312 px untuk
/// "inline") tidak pernah tercapai. Perbaikannya di UI: selama sesi
/// inline objek teks terpilih TIDAK digambar di kanvas (draft
/// hanya tampil sekali, di TextEdit), lebar diukur dari galley
/// font asli per baris, `min_size` TextEdit menimpa batas
/// Area lama, dan TextEdit multiline membungkus (wrap) +
/// tumbuh ke bawah bila teks melewati lebar kanvas.
///
/// Fungsi murni di bawah menerima lebar tiap baris hasil ukur
/// font asli (atau lebar placeholder bila draft kosong) dan
/// menentukan lebar kotak; tinggi mengikuti jumlah baris hasil
/// wrap yang diukur UI pada `inner_width`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InlineTextBoxLayout {
    /// Lebar total kotak termasuk margin dalam.
    pub width: f32,
    /// Lebar area teks di dalam kotak (batas wrap).
    pub inner_width: f32,
    /// Baris minimum: jumlah baris draft (placeholder = 1).
    pub min_rows: usize,
}

impl InlineTextBoxLayout {
    /// Lebar minimum wajar: placeholder + kursor muat, kotak
    /// tidak menyusut jadi garis saat draft kosong.
    pub const MIN_WIDTH: f32 = 160.0;
    /// Margin dalam kiri+kanan TextEdit (8 + 8).
    pub const PAD_X: f32 = 16.0;
    /// Margin dalam atas+bawah TextEdit (5 + 5).
    pub const PAD_Y: f32 = 10.0;
}

/// Lebar kotak mengikuti baris terpanjang hasil ukur font asli
/// (+ ruang kursor/spasi ekor), minimum [`InlineTextBoxLayout::MIN_WIDTH`],
/// dan tidak pernah melebihi lebar kanvas yang tersedia: teks
/// yang lebih panjang membungkus ke baris berikut (kotak tumbuh
/// ke bawah), bukan terpotong atau bergeser keluar kotak.
pub fn inline_text_box_layout(
    line_widths: &[f32],
    font_size: f32,
    available_width: f32,
) -> InlineTextBoxLayout {
    let content = line_widths.iter().copied().fold(0.0f32, f32::max);
    // Ruang kursor di ujung teks + spasi ekor yang lebarnya
    // tidak selalu ikut terukur galley.
    let cursor_room = (font_size * 0.4).clamp(6.0, 32.0);
    let desired =
        (content + InlineTextBoxLayout::PAD_X + cursor_room).max(InlineTextBoxLayout::MIN_WIDTH);
    // Kanvas lebih sempit dari minimum: kotak menyusut sampai
    // selebar kanvas (tetap di dalam), teks membungkus.
    let width = desired.min(available_width.max(24.0));
    InlineTextBoxLayout {
        width,
        inner_width: (width - InlineTextBoxLayout::PAD_X).max(1.0),
        min_rows: line_widths.len().max(1),
    }
}

/// Tinggi kotak untuk `rows` baris hasil wrap pada tinggi baris
/// font asli, termasuk margin dalam atas+bawah.
pub fn inline_text_box_height(rows: usize, line_height: f32) -> f32 {
    rows.max(1) as f32 * line_height.max(1.0) + InlineTextBoxLayout::PAD_Y
}

/// Titik kiri-atas kotak: tumbuh ke kanan/bawah dari posisi
/// teks, digeser kiri/atas bila akan melewati tepi kanvas
/// (inset 8 px), dan tidak pernah keluar dari tepi kiri/atas
/// kanvas. Kotak yang lebih besar dari kanvas sendiri tetap
/// mulai di inset kiri/atas (overflow tak terhindarkan).
pub fn inline_text_box_origin(
    pos: (f32, f32),
    size: (f32, f32),
    canvas: (f32, f32, f32, f32),
) -> (f32, f32) {
    let x = pos.0.min(canvas.2 - 8.0 - size.0).max(canvas.0 + 8.0);
    let y = pos.1.min(canvas.3 - 8.0 - size.1).max(canvas.1 + 8.0);
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_base(width: u32, height: u32, color: Color) -> ImageBuffer {
        let mut rgba = Vec::new();
        for _ in 0..width * height {
            rgba.extend_from_slice(&[color.r, color.g, color.b, color.a]);
        }
        ImageBuffer::new(width, height, rgba).unwrap()
    }

    fn pixel(image: &ImageBuffer, x: u32, y: u32) -> Color {
        let idx = (y as usize * image.width as usize + x as usize) * 4;
        Color::rgba(
            image.rgba[idx],
            image.rgba[idx + 1],
            image.rgba[idx + 2],
            image.rgba[idx + 3],
        )
    }

    #[test]
    fn undo_redo_covers_objects_and_transform() {
        let mut doc = EditorDocument::new(100, 80);
        let id = doc.add_object(
            Shape::Rectangle {
                rect: RectF::new(10.0, 10.0, 20.0, 20.0),
                filled: false,
            },
            Color::RED,
            3.0,
        );
        assert!(doc.move_selected(5.0, 0.0));
        assert!(doc.recolor_selected(Color::BLACK));
        doc.rotate_cw();
        assert_eq!(doc.document_dimensions(), (80, 100));

        assert!(doc.undo()); // rotation
        assert_eq!(doc.document_dimensions(), (100, 80));
        assert!(doc.undo()); // recolor
        assert_eq!(doc.selected_object().unwrap().color, Color::RED);
        assert!(doc.undo()); // move
        assert_eq!(doc.objects()[0].shape.bounds().x, 10.0);
        assert!(doc.undo()); // add
        assert!(doc.objects().is_empty());
        assert!(!doc.can_undo());

        assert!(doc.redo());
        assert_eq!(doc.objects().len(), 1);
        assert_eq!(doc.objects()[0].id, id);
        // A fresh mutation clears the redo stack.
        doc.set_scale(2.0);
        assert!(!doc.can_redo());
    }

    #[test]
    fn crop_flip_rotate_and_padding_dimensions() {
        let mut doc = EditorDocument::new(100, 60);
        doc.set_crop(Some(Rect::new(10, 5, 40, 20)));
        assert_eq!(doc.document_dimensions(), (40, 20));
        doc.rotate_cw();
        assert_eq!(doc.document_dimensions(), (20, 40));
        doc.set_scale(0.5);
        doc.set_padding(Padding::uniform(4, Color::WHITE).with_frame(2, Color::BLACK));
        assert_eq!(doc.output_dimensions(), (18, 28));

        let base = solid_base(100, 60, Color::rgb(10, 20, 30));
        let out = doc.render(&base).unwrap();
        assert_eq!((out.width, out.height), (18, 28));
        assert_eq!(pixel(&out, 0, 0), Color::BLACK); // frame
        assert_eq!(pixel(&out, 9, 14), Color::rgb(10, 20, 30)); // image centre
    }

    #[test]
    fn crop_is_clamped_to_base() {
        let mut doc = EditorDocument::new(50, 50);
        doc.set_crop(Some(Rect::new(40, 40, 100, 100)));
        assert_eq!(doc.crop(), Some(Rect::new(40, 40, 10, 10)));
        doc.set_crop(Some(Rect::new(500, 500, 10, 10)));
        assert_eq!(doc.crop(), None);
    }

    #[test]
    fn rotation_moves_pixels_clockwise() {
        // 2x1: red, green -> rotated CW becomes 1x2: red on top, green below.
        let base = ImageBuffer::new(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]).unwrap();
        let mut doc = EditorDocument::new(2, 1);
        doc.rotate_cw();
        let out = doc.render(&base).unwrap();
        assert_eq!((out.width, out.height), (1, 2));
        assert_eq!(pixel(&out, 0, 0), Color::rgb(255, 0, 0));
        assert_eq!(pixel(&out, 0, 1), Color::rgb(0, 255, 0));

        let mut flipped = EditorDocument::new(2, 1);
        flipped.toggle_flip_horizontal();
        let out = flipped.render(&base).unwrap();
        assert_eq!(pixel(&out, 0, 0), Color::rgb(0, 255, 0));
    }

    #[test]
    fn shapes_render_and_highlighter_stays_translucent() {
        let base = solid_base(60, 40, Color::WHITE);
        let mut doc = EditorDocument::new(60, 40);
        doc.add_object(
            Shape::Rectangle {
                rect: RectF::new(5.0, 5.0, 20.0, 10.0),
                filled: true,
            },
            Color::RED,
            2.0,
        );
        doc.add_object(
            Shape::Highlighter {
                points: vec![Point::new(5.0, 30.0), Point::new(50.0, 30.0)],
            },
            Color::YELLOW,
            8.0,
        );
        doc.add_object(
            Shape::Arrow {
                from: Point::new(35.0, 35.0),
                to: Point::new(55.0, 5.0),
            },
            Color::BLACK,
            2.0,
        );
        let out = doc.render(&base).unwrap();
        assert_eq!(pixel(&out, 15, 10), Color::RED);
        let highlighted = pixel(&out, 20, 30);
        assert!(highlighted.r > 240 && highlighted.g > 200 && highlighted.b < 200);
        assert_ne!(pixel(&out, 55, 5), Color::WHITE); // arrow tip
    }

    #[test]
    fn blur_and_pixelate_destroy_detail() {
        // Checkerboard 16x16.
        let mut rgba = Vec::new();
        for y in 0..16 {
            for x in 0..16 {
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let base = ImageBuffer::new(16, 16, rgba).unwrap();

        let mut doc = EditorDocument::new(16, 16);
        doc.add_object(
            Shape::Pixelate {
                rect: RectF::new(0.0, 0.0, 16.0, 16.0),
                block_size: 8,
            },
            Color::BLACK,
            1.0,
        );
        let out = doc.render(&base).unwrap();
        let p = pixel(&out, 0, 0);
        assert!(p.r > 100 && p.r < 160, "pixelate average, got {p:?}");
        assert_eq!(pixel(&out, 7, 7), p);

        let mut doc = EditorDocument::new(16, 16);
        doc.add_object(
            Shape::Blur {
                rect: RectF::new(0.0, 0.0, 16.0, 16.0),
                radius: 4,
            },
            Color::BLACK,
            1.0,
        );
        let out = doc.render(&base).unwrap();
        let p = pixel(&out, 8, 8);
        assert!(p.r > 90 && p.r < 170, "blur average, got {p:?}");
    }

    #[test]
    fn censor_only_render_and_large_blur_destroy_detail() {
        // Area besar (1200x900 = 1,08 MP) memicu downscale-blur;
        // detail checkerboard wajib hancur, dimensi utuh.
        let (w, h) = (1200u32, 900u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let base = ImageBuffer::new(w, h, rgba).unwrap();
        let mut doc = EditorDocument::new(w, h);
        assert!(!doc.has_censor_objects());
        doc.add_object(
            Shape::Blur {
                rect: RectF::new(0.0, 0.0, w as f32, h as f32),
                radius: 6,
            },
            Color::BLACK,
            1.0,
        );
        // Objek vektor lain tidak ikut render censor-only.
        doc.add_object(
            Shape::Rectangle {
                rect: RectF::new(10.0, 10.0, 50.0, 50.0),
                filled: true,
            },
            Color::RED,
            1.0,
        );
        assert!(doc.has_censor_objects());
        let out = doc.render_censor_only(&base).unwrap();
        assert_eq!((out.width, out.height), (w, h));
        let p = pixel(&out, 600, 450);
        assert!(p.r > 90 && p.r < 170, "large blur average, got {p:?}");
        assert_ne!(pixel(&out, 30, 30), Color::RED);
    }

    #[test]
    fn numbered_steps_auto_increment_and_render() {
        let base = solid_base(80, 40, Color::WHITE);
        let mut doc = EditorDocument::new(80, 40);
        doc.add_numbered_step(Point::new(15.0, 20.0), 10.0, Color::RED);
        doc.add_numbered_step(Point::new(45.0, 20.0), 10.0, Color::RED);
        let numbers: Vec<u32> = doc
            .objects()
            .iter()
            .map(|o| match o.shape {
                Shape::NumberedStep { number, .. } => number,
                _ => 0,
            })
            .collect();
        assert_eq!(numbers, vec![1, 2]);
        let out = doc.render(&base).unwrap();
        assert_eq!(pixel(&out, 15, 12), Color::RED); // badge body above digit
        // Undo removes step 2; adding again reuses number 2.
        assert!(doc.undo());
        doc.add_numbered_step(Point::new(65.0, 20.0), 10.0, Color::RED);
        match doc.objects().last().unwrap().shape {
            Shape::NumberedStep { number, .. } => assert_eq!(number, 2),
            _ => panic!("expected numbered step"),
        }
    }

    #[test]
    fn text_renders_with_background() {
        let base = solid_base(80, 40, Color::WHITE);
        let mut doc = EditorDocument::new(80, 40);
        doc.add_object(
            Shape::Text {
                position: Point::new(10.0, 10.0),
                text: "OK 1".to_string(),
                font_size: 14.0,
                background: Some(Color::YELLOW),
                style: TextStyle::default(),
            },
            Color::BLACK,
            1.0,
        );
        let out = doc.render(&base).unwrap();
        assert_eq!(pixel(&out, 8, 8), Color::YELLOW); // background pad
        let mut dark = 0;
        for y in 10..24 {
            for x in 10..50 {
                if pixel(&out, x, y) == Color::BLACK {
                    dark += 1;
                }
            }
        }
        assert!(dark > 10, "glyph pixels drawn: {dark}");
    }

    #[test]
    fn selection_hit_test_and_delete() {
        let mut doc = EditorDocument::new(100, 100);
        let first = doc.add_object(
            Shape::Ellipse {
                rect: RectF::new(10.0, 10.0, 40.0, 40.0),
                filled: false,
            },
            Color::RED,
            2.0,
        );
        let second = doc.add_object(
            Shape::Pen {
                points: vec![Point::new(20.0, 20.0), Point::new(30.0, 30.0)],
            },
            Color::BLACK,
            2.0,
        );
        // Topmost (pen) wins inside the overlap.
        assert_eq!(doc.select_at(Point::new(25.0, 25.0)), Some(second));
        assert_eq!(doc.select_at(Point::new(90.0, 90.0)), None);
        assert!(doc.select(Some(first)));
        assert!(doc.set_selected_thickness(6.0));
        assert_eq!(doc.selected_object().unwrap().thickness, 6.0);
        assert!(doc.delete_selected());
        assert_eq!(doc.objects().len(), 1);
        assert!(doc.undo());
        assert_eq!(doc.objects().len(), 2);
    }

    #[test]
    fn render_rejects_mismatched_base() {
        let doc = EditorDocument::new(10, 10);
        let base = solid_base(8, 8, Color::WHITE);
        assert!(matches!(
            doc.render(&base),
            Err(EditorError::BaseSizeMismatch { .. })
        ));
        assert!(matches!(
            doc.render_rgba(10, 10, &[0u8; 12]),
            Err(EditorError::InvalidBuffer { .. })
        ));
    }

    #[test]
    fn crop_session_presets_handles_and_clamp() {
        // 1:1 from a 1920x1080 full frame: centred 1080x1080.
        let mut session = CropSession::new(1920, 1080, None);
        session.set_preset(CropPreset::Square);
        assert_eq!(session.dimensions(), (1080, 1080));
        assert_eq!(session.result_rect(), Rect::new(420, 0, 1080, 1080));

        // Corner drag keeps the ratio and anchors the opposite corner.
        session.set_preset(CropPreset::Wide16x9);
        session.drag_handle(CropHandle::BottomRight, Point::new(1600.0, 2000.0));
        let (w, h) = session.dimensions();
        assert!((w as f32 / h as f32 - 16.0 / 9.0).abs() < 0.01, "{w}x{h}");
        assert!(session.rect().bottom() <= 1080.0);

        // Edge drag with a ratio keeps the perpendicular centre.
        let mut session = CropSession::new(1000, 1000, Some(Rect::new(100, 100, 800, 800)));
        session.set_preset(CropPreset::Classic4x3);
        session.drag_handle(CropHandle::Right, Point::new(700.0, 500.0));
        let rect = session.rect();
        assert!(
            (rect.width / rect.height - 4.0 / 3.0).abs() < 0.01,
            "{rect:?}"
        );
        assert!((rect.center().y - 500.0).abs() < 1.0, "{rect:?}");

        // Free drag-new + move clamp inside the base image, minimum size.
        let mut session = CropSession::new(800, 600, None);
        session.drag_new(Point::new(700.0, 500.0), Point::new(100.0, 100.0));
        assert_eq!(session.result_rect(), Rect::new(100, 100, 600, 400));
        session.move_by(10_000.0, -10_000.0);
        assert_eq!(session.result_rect(), Rect::new(200, 0, 600, 400));
        session.drag_handle(CropHandle::Left, Point::new(10_000.0, 0.0));
        assert!(session.rect().width >= MIN_CROP_SIZE);
        assert!(session.rect().right() <= 800.0);
    }

    #[test]
    fn crop_apply_is_non_destructive_with_undo_redo() {
        let mut doc = EditorDocument::new(1920, 1080);
        let mut session = CropSession::new(1920, 1080, doc.crop());
        session.drag_new(Point::new(100.0, 50.0), Point::new(900.0, 650.0));
        doc.apply_crop_session(&session);
        assert_eq!(doc.crop(), Some(Rect::new(100, 50, 800, 600)));
        assert_eq!(doc.document_dimensions(), (800, 600));

        assert!(doc.undo());
        assert_eq!(doc.crop(), None);
        assert_eq!(doc.document_dimensions(), (1920, 1080));
        assert!(doc.redo());
        assert_eq!(doc.crop(), Some(Rect::new(100, 50, 800, 600)));

        // Re-cropping from the existing crop, then full frame = no crop.
        let session = CropSession::new(1920, 1080, doc.crop());
        assert_eq!(session.dimensions(), (800, 600));
        doc.set_crop(Some(Rect::new(0, 0, 1920, 1080)));
        assert_eq!(doc.crop(), None);
    }

    #[test]
    fn new_objects_always_use_picker_colour() {
        let picker = Color::rgb(15, 118, 110); // teal #0F766E
        let settings = ToolSettings {
            color: picker,
            ..ToolSettings::default()
        };
        let drag_tools = [
            EditorTool::Arrow,
            EditorTool::Line,
            EditorTool::Rectangle,
            EditorTool::Ellipse,
            EditorTool::Pen,
            EditorTool::Highlighter,
            EditorTool::Blur,
            EditorTool::Pixelate,
        ];
        let mut doc = EditorDocument::new(400, 300);
        for tool in drag_tools {
            let points = vec![Point::new(10.0, 10.0), Point::new(90.0, 60.0)];
            let id = settings
                .add_drag_object(
                    &mut doc,
                    tool,
                    Point::new(10.0, 10.0),
                    Point::new(90.0, 60.0),
                    &points,
                )
                .unwrap_or_else(|| panic!("{tool:?} should add an object"));
            let object = doc.objects().iter().find(|o| o.id == id).unwrap();
            assert_eq!(
                (object.color.r, object.color.g, object.color.b),
                (picker.r, picker.g, picker.b),
                "{tool:?} must take the picker colour"
            );
        }
        let text_id = settings.place_text(&mut doc, Point::new(20.0, 200.0));
        let number_id = settings.place_number(&mut doc, Point::new(200.0, 200.0));
        for id in [text_id, number_id] {
            let object = doc.objects().iter().find(|o| o.id == id).unwrap();
            assert_eq!(object.color, picker);
        }
        // Changing the picker changes the NEXT object, not existing ones.
        let settings = ToolSettings {
            color: Color::rgb(220, 38, 38),
            ..settings
        };
        let id = settings.place_number(&mut doc, Point::new(300.0, 200.0));
        let object = doc.objects().iter().find(|o| o.id == id).unwrap();
        assert_eq!(object.color, Color::rgb(220, 38, 38));
    }

    #[test]
    fn single_click_places_selected_editable_text() {
        let settings = ToolSettings {
            text: "Halo".to_string(),
            ..ToolSettings::default()
        };
        let mut doc = EditorDocument::new(800, 600);
        // One click: object exists, is selected, sits at the click point.
        let id = settings.place_text(&mut doc, Point::new(120.0, 80.0));
        assert_eq!(doc.selection(), Some(id));
        let bounds = doc.selected_object().unwrap().shape.bounds();
        assert_eq!((bounds.x, bounds.y), (120.0, 80.0));
        assert!(bounds.width > 0.0 && bounds.height > 0.0, "visible box");

        // Edit in place before export (one undo step for the whole session).
        doc.record_history_snapshot();
        assert!(doc.update_selected_text_live("Halo dunia", Some(Color::WHITE), 32.0));
        assert_eq!(
            doc.selected_text().map(|(text, _, size)| (text, size)),
            Some(("Halo dunia".to_string(), 32.0))
        );
        // Drag it: live moves, single undo returns to the placed state.
        assert!(doc.translate_selected_live(30.0, 10.0));
        assert!(doc.translate_selected_live(5.0, 0.0));
        let bounds = doc.selected_object().unwrap().shape.bounds();
        // The anchor moved to (155, 90); the background chip added
        // above paints bg_padding (8) past the glyph box on every
        // side, and bounds cover the chip, so the origin is 8 less.
        assert_eq!((bounds.x, bounds.y), (147.0, 82.0));
        assert!(doc.undo());
        assert_eq!(
            doc.selected_text().map(|(text, _, _)| text),
            Some("Halo".to_string())
        );
        let bounds = doc.selected_object().unwrap().shape.bounds();
        assert_eq!((bounds.x, bounds.y), (120.0, 80.0));
    }

    #[test]
    fn wib_timestamp_filename() {
        // 2026-12-24 10:37:00 WIB == 03:37:00 UTC.
        assert_eq!(
            screenshot_filename_wib(1_798_083_420, "png"),
            "LukeCapture_2026-12-24_10-37-00.png"
        );
        // Unix epoch is 07:00 WIB on 1970-01-01.
        assert_eq!(
            screenshot_filename_wib(0, ".jpg"),
            "LukeCapture_1970-01-01_07-00-00.jpg"
        );
        // Day rollover: 17:30 UTC is already tomorrow 00:30 WIB.
        assert_eq!(
            screenshot_filename_wib(1_798_083_420 + 14 * 3600, "webp"),
            "LukeCapture_2026-12-25_00-37-00.webp"
        );
    }

    #[test]
    fn save_as_toggle_logic() {
        use SaveDecision::{AskLocation, WriteDirect};
        // Default ON: plain Save asks even with a known path.
        assert_eq!(decide_save(true, true, false), AskLocation);
        assert_eq!(decide_save(true, false, false), AskLocation);
        // OFF + known path: plain Save writes directly.
        assert_eq!(decide_save(false, true, false), WriteDirect);
        // OFF but nothing saved yet: must ask once.
        assert_eq!(decide_save(false, false, false), AskLocation);
        // Save As always asks, whatever the toggle.
        assert_eq!(decide_save(false, true, true), AskLocation);
        assert_eq!(decide_save(true, true, true), AskLocation);
    }

    #[test]
    fn every_mutation_marks_dirty_including_delete_selected() {
        // K2 regression: delete_selected used to leave the canvas stale.
        let mut doc = EditorDocument::new(100, 80);
        let start = doc.revision();
        let id = doc.add_object(
            Shape::Rectangle {
                rect: RectF::new(1.0, 1.0, 10.0, 10.0),
                filled: false,
            },
            Color::rgb(255, 0, 0),
            3.0,
        );
        assert!(doc.revision() > start, "add_object harus mark_dirty");
        let after_add = doc.revision();
        assert!(doc.select(Some(id)));
        assert!(doc.delete_selected());
        assert!(
            doc.revision() > after_add,
            "delete_selected harus mark_dirty (K2)"
        );
        // Transform + property + history mutations all bump the revision.
        let mut last = doc.revision();
        doc.rotate_cw();
        assert!(doc.revision() > last);
        last = doc.revision();
        doc.toggle_flip_horizontal();
        assert!(doc.revision() > last);
        last = doc.revision();
        doc.set_padding(Padding::uniform(8, Color::WHITE));
        assert!(doc.revision() > last);
        last = doc.revision();
        assert!(doc.undo());
        assert!(doc.revision() > last, "undo harus mark_dirty");
        last = doc.revision();
        assert!(doc.redo());
        assert!(doc.revision() > last, "redo harus mark_dirty");
        // Live property edits too.
        doc.add_object(
            Shape::Line {
                from: Point::new(0.0, 0.0),
                to: Point::new(5.0, 5.0),
            },
            Color::BLACK,
            2.0,
        );
        last = doc.revision();
        assert!(doc.recolor_selected_live(Color::rgb(0, 0, 255)));
        assert!(doc.revision() > last);
        last = doc.revision();
        assert!(doc.set_selected_thickness_live(6.0));
        assert!(doc.revision() > last);
        last = doc.revision();
        assert!(doc.translate_selected_live(1.0, 1.0));
        assert!(doc.revision() > last);
    }

    #[test]
    fn separable_blur_large_radius_still_destroys_detail() {
        // S7: big radius takes the downscale path; result must still be
        // a smooth average, not the original checkerboard.
        let mut doc = EditorDocument::new(64, 64);
        doc.add_object(
            Shape::Blur {
                rect: RectF::new(0.0, 0.0, 64.0, 64.0),
                radius: 32,
            },
            Color::BLACK,
            1.0,
        );
        let mut rgba = Vec::new();
        for y in 0..64 {
            for x in 0..64 {
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let base = ImageBuffer::new(64, 64, rgba).unwrap();
        let out = doc.render(&base).unwrap();
        let centre = (32 * 64 + 32) * 4;
        let value = out.rgba[centre];
        assert!(
            (100..=155).contains(&value),
            "blur besar harus rata-rata ~127, dapat {value}"
        );
    }

    #[test]
    fn eyedropper_samples_original_pixel_through_crop_and_rotation() {
        // Buffer 4x2: tiap piksel warna unik (r = x*40, g = y*100).
        let mut rgba = Vec::new();
        for y in 0..2u8 {
            for x in 0..4u8 {
                rgba.extend_from_slice(&[x * 40, y * 100, 7, 255]);
            }
        }
        let base = ImageBuffer::new(4, 2, rgba).unwrap();
        let mut doc = EditorDocument::new(4, 2);
        // Tanpa crop: titik dokumen = piksel asli persis.
        assert_eq!(
            doc.sample_base_pixel(&base, Point::new(2.9, 1.1)),
            Some(Color::rgba(80, 100, 7, 255))
        );
        assert_eq!(doc.sample_base_pixel(&base, Point::new(4.0, 0.0)), None);
        assert_eq!(doc.sample_base_pixel(&base, Point::new(-0.5, 0.0)), None);
        // Crop x=1..3: dokumen (0,0) adalah piksel asli (1,0).
        doc.set_crop(Some(Rect::new(1, 0, 2, 2)));
        assert_eq!(
            doc.sample_base_pixel(&base, Point::new(0.0, 0.0)),
            Some(Color::rgba(40, 0, 7, 255))
        );
        // Rotasi 90 CW: dokumen (0,0) = crop (0, crop_h-1) =
        // piksel asli (1,1).
        doc.rotate_cw();
        assert_eq!(
            doc.sample_base_pixel(&base, Point::new(0.0, 0.0)),
            Some(Color::rgba(40, 100, 7, 255))
        );
    }

    #[test]
    fn inline_text_focus_retention_multi_frame_dan_blokir_shortcut() {
        let mut policy = InlineTextPolicy::new();
        // Akar masalah RC9: frame press penempatan TextEdit
        // berfokus, tetapi pointer masih ditahan — belum settled,
        // fokus harus tetap diminta.
        assert!(policy.needs_focus_request());
        policy.note_focus_frame(true, true);
        assert!(!policy.focus_settled());
        assert!(policy.needs_focus_request());
        // Frame release: egui menyerahkan fokus (klik selesai
        // milik kanvas), permintaan ulang frame itu memulihkannya,
        // tetapi klik baru selesai = pointer_busy, belum settled.
        policy.note_focus_frame(true, true);
        assert!(policy.needs_focus_request());
        // Frame idle pertama: fokus bertahan, pointer lepas =
        // settled. Sesudah itu tidak pernah minta lagi (kursor/
        // seleksi tidak direset selama mengetik).
        policy.note_focus_frame(true, false);
        assert!(policy.focus_settled());
        for _ in 0..60 {
            assert!(!policy.needs_focus_request());
            policy.note_focus_frame(true, false);
        }
        // Tanpa fokus tidak pernah settled.
        let mut belum = InlineTextPolicy::new();
        belum.note_focus_frame(false, false);
        assert!(belum.needs_focus_request());
        // Enter polos: minta lagi sampai settled lagi.
        policy.request_focus_again();
        assert!(policy.needs_focus_request());
        policy.note_focus_frame(true, false);
        assert!(!policy.needs_focus_request());
        // RC9: fokus hilang tidak pernah menutup sesi, sebelum
        // maupun sesudah settled (kedip fokus fisik).
        assert!(!policy.should_finish_on_focus_loss(true));
        assert!(!policy.should_finish_on_focus_loss(false));
        // Klik luar ditekan 3 frame pertama, lalu menyelesaikan.
        assert!(policy.suppressing_outside_click());
        assert!(!policy.should_finish_on_outside_click(false));
        for _ in 0..InlineTextPolicy::SUPPRESS_OUTSIDE_CLICK_FRAMES {
            policy.tick_frame();
        }
        assert!(!policy.suppressing_outside_click());
        assert!(policy.should_finish_on_outside_click(false));
        // Klik di dalam tidak pernah menyelesaikan.
        assert!(!policy.should_finish_on_outside_click(true));
        // Klik di dalam kotak tidak menutup; di luar menutup.
        let rect = (100.0, 50.0, 300.0, 90.0);
        assert!(InlineTextPolicy::click_inside_edit_box(rect, 150.0, 70.0));
        assert!(InlineTextPolicy::click_inside_edit_box(rect, 100.0, 50.0));
        assert!(!InlineTextPolicy::click_inside_edit_box(rect, 320.0, 70.0));
        assert!(!InlineTextPolicy::click_inside_edit_box(rect, 150.0, 120.0));
        // Shortcut alat terblokir selama sesi aktif.
        assert!(InlineTextPolicy::editor_shortcut_blocked(true));
        assert!(!InlineTextPolicy::editor_shortcut_blocked(false));
    }

    #[test]
    fn kotak_inline_membesar_mengikuti_teks_dan_tidak_memotong() {
        // Draft kosong/placeholder pendek: lebar minimum wajar.
        let kosong = inline_text_box_layout(&[90.0], 28.0, 1200.0);
        assert_eq!(kosong.width, InlineTextBoxLayout::MIN_WIDTH);
        assert_eq!(kosong.min_rows, 1);
        assert_eq!(inline_text_box_layout(&[], 28.0, 1200.0).width, 160.0);

        // Teks membesar: kotak ikut membesar, selalu lebih lebar
        // dari isi terukur (margin + ruang kursor), tanpa cap
        // 520 lama yang membuat teks menyembul keluar.
        let pendek = inline_text_box_layout(&[200.0], 66.0, 1600.0);
        let panjang = inline_text_box_layout(&[700.0], 66.0, 1600.0);
        assert!(pendek.width > 200.0 + InlineTextBoxLayout::PAD_X);
        assert!(panjang.width > pendek.width);
        assert!(panjang.width > 700.0 + InlineTextBoxLayout::PAD_X);
        assert!(panjang.inner_width > 700.0);

        // Multi-baris: lebar dari baris terpanjang, baris
        // minimum = jumlah baris, tinggi tumbuh per baris.
        let multi = inline_text_box_layout(&[120.0, 340.0, 80.0], 28.0, 1200.0);
        assert_eq!(multi.min_rows, 3);
        assert!(multi.inner_width > 340.0);
        assert!(inline_text_box_height(3, 34.0) > inline_text_box_height(1, 34.0));
        assert_eq!(
            inline_text_box_height(3, 34.0),
            3.0 * 34.0 + InlineTextBoxLayout::PAD_Y
        );
        assert_eq!(
            inline_text_box_height(0, 34.0),
            inline_text_box_height(1, 34.0)
        );

        // Teks lebih lebar dari kanvas: kotak mentok selebar
        // kanvas dan inner_width < isi, jadi UI membungkus teks
        // ke bawah alih-alih memotong/menggesernya keluar.
        let mentok = inline_text_box_layout(&[2000.0], 66.0, 800.0);
        assert_eq!(mentok.width, 800.0);
        assert!(mentok.inner_width < 2000.0);

        // Kanvas lebih sempit dari lebar minimum: kotak
        // menyusut selebar kanvas, tetap di dalam.
        assert_eq!(inline_text_box_layout(&[90.0], 28.0, 100.0).width, 100.0);
    }

    #[test]
    fn kotak_inline_tetap_di_dalam_kanvas() {
        let canvas = (0.0, 0.0, 1000.0, 700.0);
        // Muat: posisi teks tidak berubah (tumbuh kanan/bawah).
        assert_eq!(
            inline_text_box_origin((100.0, 100.0), (300.0, 80.0), canvas),
            (100.0, 100.0)
        );
        // Dekat tepi kanan/bawah: digeser kiri/atas secukupnya.
        assert_eq!(
            inline_text_box_origin((900.0, 650.0), (300.0, 80.0), canvas),
            (692.0, 612.0)
        );
        // Kotak lebih besar dari kanvas: mulai di inset kiri/atas.
        assert_eq!(
            inline_text_box_origin((500.0, 300.0), (1200.0, 900.0), canvas),
            (8.0, 8.0)
        );
    }

    #[test]
    fn top_bar_muat_utuh_di_1024_dan_normal_di_1366() {
        // Panel top-bar: margin 10 px kiri/kanan, jadi lebar isi
        // jendela 1024 = 1004 dan 1366 = 1346.
        let at_1024 = EditorTopBarLayout::for_available_width(1024.0 - 20.0);
        assert!(at_1024.compact, "1024px harus layout kompak");
        assert!(
            at_1024.required_content_width(false) <= 1004.0,
            "kompak butuh {} > 1004",
            at_1024.required_content_width(false)
        );
        // Label hijau "✓ Tersalin!" yang lebih lebar pun muat:
        // Menu + semua alat + Undo/Redo/Pin + Salin/Simpan
        // Sebagai/Simpan terlihat tanpa overlap dan tanpa scroll.
        assert!(
            at_1024.required_content_width(true) <= 1004.0,
            "kompak tersalin butuh {} > 1004",
            at_1024.required_content_width(true)
        );
        // Crop kompak ikon saja (tanpa label) selebar ikon lain.
        assert_eq!(at_1024.crop_width, at_1024.tool_width);
        let at_1366 = EditorTopBarLayout::for_available_width(1366.0 - 20.0);
        assert!(!at_1366.compact, "1366px harus layout normal");
        assert!(at_1366.required_content_width(true) <= 1346.0);
        // Layout normal memang tidak muat di 1024 (akar overlap
        // screenshot CI), jadi ambang kompak tidak boleh naik.
        assert!(at_1366.required_content_width(false) > 1004.0);
    }
}

#[cfg(test)]
mod rc12_top_bar_tests {
    use super::*;

    #[test]
    fn tombol_aksi_membesar_saat_label_lebih_lebar() {
        let mut layout = EditorTopBarLayout::for_available_width(972.0);
        let before = layout.save_as_width;
        // Label 140 px lebih lebar dari anggaran kompak 134 px:
        // inilah bentuk B18-N5, label tergambar keluar kotak.
        layout.widen_to_fit(TopBarLabelWidths {
            save_as: 140.0,
            ..Default::default()
        });
        assert!(layout.save_as_width > before);
        assert!(layout.save_as_width >= 140.0 + TOP_BAR_BUTTON_PADDING);
        // Tombol lain tidak diukur (0) tetap pada anggaran semula.
        assert_eq!(layout.save_width, 84.0);
        assert_eq!(layout.menu_width, 104.0);
    }

    #[test]
    fn tombol_aksi_tidak_pernah_mengecil() {
        let mut layout = EditorTopBarLayout::for_available_width(1346.0);
        let before = layout;
        layout.widen_to_fit(TopBarLabelWidths {
            menu: 10.0,
            save: 10.0,
            save_as: 10.0,
            copy: 10.0,
            copied: 10.0,
        });
        assert_eq!(layout, before);
    }

    #[test]
    fn label_terlalu_lebar_memicu_scroll_bukan_potong() {
        // Jendela 992 px (isi 972). Label Simpan Sebagai 200 px
        // tidak mungkin dipotong; anggaran naik dan pemanggil
        // melihat kebutuhan > tersedia, jadi ScrollArea dipakai.
        let mut layout = EditorTopBarLayout::for_available_width(972.0);
        assert!(layout.required_content_width(true) <= 972.0);
        layout.widen_to_fit(TopBarLabelWidths {
            save_as: 200.0,
            ..Default::default()
        });
        assert!(layout.required_content_width(true) > 972.0);
        assert!(layout.save_as_width >= 200.0 + TOP_BAR_BUTTON_PADDING);
    }
}

#[cfg(test)]
mod rc10_tests {
    use super::*;

    #[test]
    fn top_bar_muat_di_semua_lebar_wajib() {
        for window in [760.0, 800.0, 992.0, 1024.0, 1180.0, 1366.0, 1920.0] {
            let available = window - 20.0;
            let layout = EditorTopBarLayout::for_available_width(available);
            if window >= 992.0 {
                assert!(
                    layout.required_content_width(true) <= available,
                    "jendela {window}: perlu {} > {available}",
                    layout.required_content_width(true)
                );
                assert!(layout.required_content_width(false) <= available);
            }
        }
        // S240 persis: 992 isi 972, Simpan utuh termasuk tersalin.
        let layout = EditorTopBarLayout::for_available_width(972.0);
        assert!(layout.compact);
        assert!(layout.spacing >= 4.0);
        assert!(layout.required_content_width(true) <= 972.0);
    }

    #[test]
    fn latar_teks_default_off() {
        let settings = ToolSettings::default();
        assert!(!settings.text_background);
        assert_eq!(settings.text_background_color(), None);
    }

    #[test]
    fn duplikat_layer_rotasi_stempel_dan_undo_seleksi() {
        let mut doc = EditorDocument::new(200, 200);
        let first = doc.add_object(
            Shape::Rectangle {
                rect: RectF::new(10.0, 10.0, 40.0, 30.0),
                filled: true,
            },
            Color::RED,
            2.0,
        );
        let copy = doc.duplicate_selected().unwrap();
        assert_ne!(first, copy);
        assert_eq!(doc.objects().len(), 2);
        assert!(doc.move_selected_layer(-1));
        assert_eq!(doc.objects()[0].id, copy);
        assert!(doc.rotate_selected(17.0, true));
        assert_eq!(doc.selected_object().unwrap().rotation_deg, 15.0);
        let stamp = doc.add_stamp(StampKind::Check, Point::new(100.0, 100.0), Color::BLACK);
        assert_eq!(doc.selection(), Some(stamp));
        // Undo menghapus stempel dan memulihkan seleksi copy.
        assert!(doc.undo());
        assert_eq!(doc.selection(), Some(copy));
        assert!(doc.redo());
        assert_eq!(doc.selection(), Some(stamp));
    }

    #[test]
    fn rotasi_objek_ter_render() {
        let base = ImageBuffer::new(100, 100, vec![255u8; 100 * 100 * 4]).unwrap();
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(
            Shape::Line {
                from: Point::new(20.0, 50.0),
                to: Point::new(80.0, 50.0),
            },
            Color::BLACK,
            3.0,
        );
        assert!(doc.rotate_selected(90.0, false));
        let out = doc.render(&base).unwrap();
        let dark = |x: u32, y: u32| out.rgba[((y * 100 + x) * 4) as usize] < 100;
        // Garis horizontal diputar 90 derajat menjadi vertikal.
        assert!(dark(50, 25), "ujung atas garis vertikal");
        assert!(dark(50, 75), "ujung bawah garis vertikal");
        assert!(!dark(25, 50), "bekas horizontal harus kosong");
    }

    #[test]
    fn gaya_teks_bold_underline_shadow_ter_render() {
        let base = ImageBuffer::new(160, 80, vec![255u8; 160 * 80 * 4]).unwrap();
        let mut doc = EditorDocument::new(160, 80);
        doc.add_object(
            Shape::Text {
                position: Point::new(10.0, 10.0),
                text: "OK".to_string(),
                font_size: 28.0,
                background: None,
                style: TextStyle {
                    bold: true,
                    underline: true,
                    shadow: true,
                    ..TextStyle::default()
                },
            },
            Color::BLACK,
            1.0,
        );
        let out = doc.render(&base).unwrap();
        let dark = out
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] < 100)
            .count();
        assert!(dark > 50, "piksel gelap {dark}");
    }
}

#[cfg(test)]
mod rc11_tests {
    use super::*;

    fn white_base(width: u32, height: u32) -> ImageBuffer {
        ImageBuffer::new(
            width,
            height,
            vec![255u8; width as usize * height as usize * 4],
        )
        .unwrap()
    }

    fn text_doc(rotation_deg: f32) -> EditorDocument {
        let mut doc = EditorDocument::new(320, 200);
        doc.add_object(
            Shape::Text {
                position: Point::new(60.0, 70.0),
                text: "Halo Ag 123".to_string(),
                font_size: 40.0,
                background: None,
                style: TextStyle::default(),
            },
            Color::BLACK,
            1.0,
        );
        if rotation_deg != 0.0 {
            assert!(doc.rotate_selected(rotation_deg, false));
        }
        doc
    }

    #[test]
    fn teks_miring_30_derajat_anti_alias_bukan_blok() {
        let out = text_doc(30.0).render(&white_base(320, 200)).unwrap();
        let mut intermediate = 0usize;
        let mut dark = 0usize;
        for pixel in out.rgba.as_chunks::<4>().0 {
            match pixel[0] {
                0..=40 => dark += 1,
                41..=214 => intermediate += 1,
                _ => {}
            }
        }
        assert!(dark > 100, "inti glyph gelap: {dark}");
        // Bitmap 3x5 lama + rotasi nearest hanya menghasilkan
        // hitam/putih; anti-alias wajib punya banyak abu antara.
        assert!(
            intermediate > 80,
            "piksel abu perantara anti-alias: {intermediate}"
        );
    }

    #[test]
    fn teks_lurus_anti_alias_dan_huruf_kecil_beda() {
        let mask = rasterize_text_fallback(&TextRasterRequest {
            text: "Ag",
            font_size: 40.0,
            family: FontFamily::Sans,
            bold: false,
            italic: false,
        })
        .unwrap();
        assert!(mask.advance > 30.0, "advance nyata: {}", mask.advance);
        assert!(
            mask.coverage.iter().any(|&v| (20..235).contains(&v)),
            "coverage harus bergradasi, bukan 0/255 blok"
        );
        // 'g' descender: ada coverage di bawah garis dasar
        // (origin.y + 0,82 em), yang tidak dimiliki glyph 3x5.
        let baseline_row = (mask.origin.y + 40.0 * 0.82) as usize;
        let below = mask
            .coverage
            .chunks(mask.width as usize)
            .skip(baseline_row + 2)
            .flatten()
            .filter(|&&v| v > 40)
            .count();
        assert!(below > 0, "descender g harus turun di bawah garis dasar");
    }

    #[test]
    fn teks_terpotong_bersih_mengikuti_crop_kanvas() {
        // Teks menyeberangi tepi kanan kanvas hasil crop:
        // render tidak panik, bagian dalam tetap tergambar,
        // dan tidak ada piksel bocor di luar dimensi hasil.
        let mut doc = EditorDocument::new(200, 120);
        doc.set_crop(Some(Rect::new(0, 0, 120, 120)));
        doc.add_object(
            Shape::Text {
                position: Point::new(80.0, 40.0),
                text: "Panjang sekali".to_string(),
                font_size: 32.0,
                background: None,
                style: TextStyle::default(),
            },
            Color::BLACK,
            1.0,
        );
        assert!(doc.rotate_selected(25.0, false));
        let out = doc.render(&white_base(200, 120)).unwrap();
        assert_eq!((out.width, out.height), (120, 120));
        let dark = out
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] < 100)
            .count();
        assert!(dark > 20, "bagian teks di dalam crop tergambar: {dark}");
    }

    #[test]
    fn kontras_isian_slider_gelap_dan_terang_minimal_3() {
        // Trek + latar tema gelap dan terang dari palet UI.
        let dark_fill = slider_fill_color(true);
        for background in [Color::rgb(0x30, 0x36, 0x3D), Color::rgb(0x11, 0x13, 0x17)] {
            let ratio = contrast_ratio(dark_fill, background);
            assert!(ratio >= 3.0, "gelap vs {background:?}: {ratio:.2}:1");
        }
        let light_fill = slider_fill_color(false);
        for background in [Color::rgb(0xD0, 0xD7, 0xDE), Color::rgb(0xF5, 0xF6, 0xF8)] {
            let ratio = contrast_ratio(light_fill, background);
            assert!(ratio >= 3.0, "terang vs {background:?}: {ratio:.2}:1");
        }
    }

    #[test]
    fn space_drag_pan_dan_preview_tajam() {
        assert!(canvas_press_is_pan(false, true, false), "Space+Drag pan");
        assert!(canvas_press_is_pan(true, false, false), "tengah pan");
        assert!(
            !canvas_press_is_pan(false, true, true),
            "mengetik: bukan pan"
        );
        assert!(!canvas_press_is_pan(false, false, false));
        assert!(preview_uses_nearest(1.0));
        assert!(preview_uses_nearest(2.0));
        assert!(!preview_uses_nearest(0.99));
    }

    #[test]
    fn label_hasil_crop_tukar_saat_rotasi_90_270() {
        let session = CropSession::new(400, 300, Some(Rect::new(0, 0, 320, 180)));
        assert_eq!(session.dimensions_for_rotation(Rotation::Deg0), (320, 180));
        assert_eq!(session.dimensions_for_rotation(Rotation::Deg90), (180, 320));
        assert_eq!(
            session.dimensions_for_rotation(Rotation::Deg180),
            (320, 180)
        );
        assert_eq!(
            session.dimensions_for_rotation(Rotation::Deg270),
            (180, 320)
        );
    }

    #[test]
    fn simpan_sebagai_kompak_tidak_terpangkas() {
        let layout = EditorTopBarLayout::for_available_width(972.0);
        assert!(layout.compact);
        // "Simpan Sebagai..." font 14,5 butuh >116 px lama.
        assert!(layout.save_as_width >= 130.0, "{}", layout.save_as_width);
        assert!(layout.required_content_width(true) <= 972.0);
    }
}

/// RC10 color picker: RGB -> HSV (h 0..360, s/v 0..1).
pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let h = if h < 0.0 { h + 360.0 } else { h };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

/// RC10 color picker: HSV -> RGB.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}

/// RC10: parse "#RRGGBB" / "RRGGBB" / "#RGB".
pub fn parse_hex_color(text: &str) -> Option<(u8, u8, u8)> {
    let t = text.trim().trim_start_matches('#');
    let expand = |s: &str| -> Option<String> {
        match s.len() {
            6 => Some(s.to_string()),
            3 => Some(s.chars().flat_map(|c| [c, c]).collect()),
            _ => None,
        }
    };
    let t = expand(t)?;
    let v = u32::from_str_radix(&t, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

#[cfg(test)]
mod rc10_color_tests {
    use super::*;
    #[test]
    fn hsv_roundtrip_primaries() {
        for (r, g, b) in [
            (255, 0, 0),
            (0, 255, 0),
            (0, 0, 255),
            (20, 184, 166),
            (128, 128, 128),
        ] {
            let (h, s, v) = rgb_to_hsv(r, g, b);
            let (r2, g2, b2) = hsv_to_rgb(h, s, v);
            assert!((r as i32 - r2 as i32).abs() <= 1, "{r} vs {r2}");
            assert!((g as i32 - g2 as i32).abs() <= 1);
            assert!((b as i32 - b2 as i32).abs() <= 1);
        }
    }
    #[test]
    fn hex_parse_forms() {
        assert_eq!(parse_hex_color("#14B8A6"), Some((0x14, 0xB8, 0xA6)));
        assert_eq!(parse_hex_color("fff"), Some((255, 255, 255)));
        assert_eq!(parse_hex_color("#xyz"), None);
        assert_eq!(parse_hex_color(""), None);
    }
}

// ---------------------------------------------------------------------------
// RC12 B05-N10: anotasi ikut crop/rotasi/flip
// ---------------------------------------------------------------------------
//
// Objek disimpan dalam ruang dokumen. Saat geometri gambar berubah, objek
// dipetakan dulu ke ruang gambar dasar, geometri diubah, lalu dipetakan
// kembali. Dengan begitu garis yang menandai tombol tetap menempel pada
// tombol itu setelah pengguna memotong atau memutar tangkapan layar.

#[derive(Clone, Copy)]
struct Geometry {
    crop: Option<Rect>,
    rotation: Rotation,
    flip_h: bool,
    flip_v: bool,
}

fn crop_origin_and_dims(
    crop: Option<Rect>,
    base_width: u32,
    base_height: u32,
) -> ((f32, f32), (f32, f32)) {
    match crop {
        Some(rect) => (
            (rect.x as f32, rect.y as f32),
            (rect.width as f32, rect.height as f32),
        ),
        None => ((0.0, 0.0), (base_width as f32, base_height as f32)),
    }
}

/// Ruang dokumen -> ruang gambar dasar. Urutan: rotasi, lalu flip.
fn doc_point_to_base(
    point: Point,
    crop: Option<Rect>,
    rotation: Rotation,
    flip_h: bool,
    flip_v: bool,
    base_width: u32,
    base_height: u32,
) -> Point {
    let ((origin_x, origin_y), (crop_w, crop_h)) =
        crop_origin_and_dims(crop, base_width, base_height);
    let (x, y) = match rotation {
        Rotation::Deg0 => (point.x, point.y),
        Rotation::Deg90 => (point.y, crop_h - point.x),
        Rotation::Deg180 => (crop_w - point.x, crop_h - point.y),
        Rotation::Deg270 => (crop_w - point.y, point.x),
    };
    let x = if flip_h { crop_w - x } else { x };
    let y = if flip_v { crop_h - y } else { y };
    Point::new(origin_x + x, origin_y + y)
}

/// Ruang gambar dasar -> ruang dokumen. Urutan kebalikan: buka flip, lalu
/// rotasi.
fn base_point_to_doc(
    point: Point,
    crop: Option<Rect>,
    rotation: Rotation,
    flip_h: bool,
    flip_v: bool,
    base_width: u32,
    base_height: u32,
) -> Point {
    let ((origin_x, origin_y), (crop_w, crop_h)) =
        crop_origin_and_dims(crop, base_width, base_height);
    let x = point.x - origin_x;
    let y = point.y - origin_y;
    let x = if flip_h { crop_w - x } else { x };
    let y = if flip_v { crop_h - y } else { y };
    let (doc_x, doc_y) = match rotation {
        Rotation::Deg0 => (x, y),
        Rotation::Deg90 => (crop_h - y, x),
        Rotation::Deg180 => (crop_w - x, crop_h - y),
        Rotation::Deg270 => (y, crop_w - x),
    };
    Point::new(doc_x, doc_y)
}

impl EditorDocument {
    fn geometry(&self) -> Geometry {
        Geometry {
            crop: self.state.crop,
            rotation: self.state.rotation,
            flip_h: self.state.flip_horizontal,
            flip_v: self.state.flip_vertical,
        }
    }

    /// Apply a document geometry change (crop / rotate / flip) and
    /// carry every annotation with the image content.
    ///
    /// The relative transform is doc-before -> base -> doc-after, an
    /// orthogonal map. Points map directly, but two things need
    /// more than point mapping:
    /// - Text: only its anchor used to move, so a flipped label
    ///   landed a whole text-width off (partly off-canvas) and a
    ///   rotated label kept reading horizontally. The text box
    ///   centre is mapped instead and the anchor rebuilt from the
    ///   unchanged extent, so the box stays glued to its content.
    /// - `rotation_deg`: the object's own direction is mapped
    ///   through the same transform (rotate adds 90/180/270, flip H
    ///   mirrors to 180-deg, flip V to -deg), instead of being
    ///   copied unchanged. Censor regions stay axis-aligned at 0:
    ///   their rect corners already encode the new geometry.
    fn remap_objects(&mut self, apply: impl FnOnce(&mut EditorDocument)) {
        let before = self.geometry();
        self.record_history();
        apply(self);
        let after = self.geometry();
        let (base_width, base_height) = (self.base_width, self.base_height);
        let map = |point: Point| -> Point {
            let base = doc_point_to_base(
                point,
                before.crop,
                before.rotation,
                before.flip_h,
                before.flip_v,
                base_width,
                base_height,
            );
            base_point_to_doc(
                base,
                after.crop,
                after.rotation,
                after.flip_h,
                after.flip_v,
                base_width,
                base_height,
            )
        };
        // Linear part of the relative transform, from basis vectors.
        let origin = map(Point::new(0.0, 0.0));
        let axis_x = {
            let p = map(Point::new(1.0, 0.0));
            Point::new(p.x - origin.x, p.y - origin.y)
        };
        let axis_y = {
            let p = map(Point::new(0.0, 1.0));
            Point::new(p.x - origin.x, p.y - origin.y)
        };
        for object in &mut self.state.objects {
            object.shape = match &object.shape {
                Shape::Text {
                    position,
                    text,
                    font_size,
                    background,
                    style,
                } => {
                    let (w, h) = text_extent(text, *font_size);
                    let centre = map(Point::new(position.x + w / 2.0, position.y + h / 2.0));
                    Shape::Text {
                        position: Point::new(centre.x - w / 2.0, centre.y - h / 2.0),
                        text: text.clone(),
                        font_size: *font_size,
                        background: *background,
                        style: *style,
                    }
                }
                shape => shape.map_points(&map),
            };
            object.rotation_deg = if object.is_censor() {
                0.0
            } else {
                transform_direction_deg(object.rotation_deg, axis_x, axis_y)
            };
        }
    }
}

#[cfg(test)]
mod rc12_annotation_transform_tests {
    use super::*;

    fn line_object() -> Shape {
        Shape::Line {
            from: Point::new(10.0, 12.0),
            to: Point::new(30.0, 32.0),
        }
    }

    fn endpoints(shape: &Shape) -> (Point, Point) {
        match shape {
            Shape::Line { from, to } => (*from, *to),
            other => panic!("bukan garis: {other:?}"),
        }
    }

    #[test]
    fn crop_menggeser_anotasi() {
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(line_object(), Color::RED, 2.0);
        doc.set_crop(Some(Rect::new(5, 7, 40, 40)));
        let (from, to) = endpoints(&doc.objects()[0].shape);
        assert_eq!((from.x, from.y), (5.0, 5.0));
        assert_eq!((to.x, to.y), (25.0, 25.0));
    }

    #[test]
    fn rotasi_90_memutar_anotasi() {
        let mut doc = EditorDocument::new(100, 50);
        doc.add_object(line_object(), Color::RED, 2.0);
        doc.rotate_cw();
        let (from, to) = endpoints(&doc.objects()[0].shape);
        // Titik (x, y) -> (tinggi_lama - y, x).
        assert_eq!((from.x, from.y), (38.0, 10.0));
        assert_eq!((to.x, to.y), (18.0, 30.0));
        assert_eq!(doc.document_dimensions(), (50, 100));
    }

    #[test]
    fn flip_horizontal_memantulkan_anotasi() {
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(line_object(), Color::RED, 2.0);
        doc.toggle_flip_horizontal();
        let (from, to) = endpoints(&doc.objects()[0].shape);
        assert_eq!((from.x, from.y), (90.0, 12.0));
        assert_eq!((to.x, to.y), (70.0, 32.0));
    }

    #[test]
    fn pemetaan_bolak_balik_kembali_ke_titik_awal() {
        let crop = Some(Rect::new(11, 23, 300, 200));
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            for (flip_h, flip_v) in [(false, false), (true, false), (false, true), (true, true)] {
                let point = Point::new(37.0, 91.0);
                let base = doc_point_to_base(point, crop, rotation, flip_h, flip_v, 640, 480);
                let back = base_point_to_doc(base, crop, rotation, flip_h, flip_v, 640, 480);
                assert!(
                    (back.x - point.x).abs() < 0.01 && (back.y - point.y).abs() < 0.01,
                    "{rotation:?} flip=({flip_h},{flip_v}): {point:?} -> {base:?} -> {back:?}"
                );
            }
        }
    }

    #[test]
    fn crop_tanpa_perubahan_tidak_membuat_undo() {
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(line_object(), Color::RED, 2.0);
        // add_object sudah mencatat satu langkah undo. Yang diuji adalah
        // set_crop tanpa perubahan: revisi tidak boleh naik.
        let before = doc.revision();
        doc.set_crop(None); // sudah tanpa crop
        assert_eq!(
            doc.revision(),
            before,
            "set_crop tanpa perubahan tidak boleh menandai dokumen kotor"
        );
    }
}

#[cfg(test)]
mod rc12_nudge_tests {
    use super::*;

    fn line() -> Shape {
        Shape::Line {
            from: Point::new(10.0, 12.0),
            to: Point::new(30.0, 32.0),
        }
    }

    fn endpoints(shape: &Shape) -> (Point, Point) {
        match shape {
            Shape::Line { from, to } => (*from, *to),
            other => panic!("bukan garis: {other:?}"),
        }
    }

    #[test]
    fn dorongan_menggeser_objek_terpilih() {
        let mut doc = EditorDocument::new(200, 200);
        doc.add_object(line(), Color::RED, 2.0);
        assert!(doc.nudge_selected_live(1.0, -2.0));
        let (from, to) = endpoints(&doc.objects()[0].shape);
        assert_eq!((from.x, from.y), (11.0, 10.0));
        assert_eq!((to.x, to.y), (31.0, 30.0));
    }

    #[test]
    fn dorongan_tanpa_seleksi_tidak_mengubah_apa_pun() {
        let mut doc = EditorDocument::new(200, 200);
        doc.add_object(line(), Color::RED, 2.0);
        doc.select(None);
        let before = doc.revision();
        assert!(!doc.nudge_selected_live(1.0, 1.0));
        assert_eq!(doc.revision(), before);
    }

    #[test]
    fn dorongan_nol_tidak_mengotori_dokumen() {
        let mut doc = EditorDocument::new(200, 200);
        doc.add_object(line(), Color::RED, 2.0);
        let before = doc.revision();
        assert!(!doc.nudge_selected_live(0.0, 0.0));
        assert!(!doc.nudge_selected_live(f32::NAN, 1.0));
        assert_eq!(doc.revision(), before);
    }

    #[test]
    fn satu_snapshot_mengembalikan_seluruh_rentetan() {
        let mut doc = EditorDocument::new(200, 200);
        doc.add_object(line(), Color::RED, 2.0);
        // Pemanggil mencatat satu snapshot di awal rentetan.
        doc.record_history_snapshot();
        for _ in 0..10 {
            assert!(doc.nudge_selected_live(1.0, 0.0));
        }
        let (from, _) = endpoints(&doc.objects()[0].shape);
        assert_eq!(from.x, 20.0);
        assert!(doc.undo());
        let (from, _) = endpoints(&doc.objects()[0].shape);
        assert_eq!(from.x, 10.0, "undo harus membatalkan sepuluh langkah");
    }
}

#[cfg(test)]
mod rc12_constrain_tests {
    use super::{EditorTool, Point, ToolSettings};

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn garis_horizontal_dikunci_tetap_datar() {
        let start = Point::new(10.0, 10.0);
        let end =
            ToolSettings::constrain_drag(EditorTool::Line, start, Point::new(110.0, 14.0), true);
        assert!(near(end.y, start.y), "y harus sama, dapat {}", end.y);
        assert!(end.x > 100.0);
    }

    #[test]
    fn ctrl_memutar_ke_45_derajat_dengan_panjang_tetap() {
        let start = Point::new(0.0, 0.0);
        let raw = Point::new(100.0, 90.0);
        let end = ToolSettings::constrain_drag(EditorTool::Arrow, start, raw, true);
        let before = raw.x.hypot(raw.y);
        let after = end.x.hypot(end.y);
        assert!(near(before, after), "panjang {before} jadi {after}");
        assert!(near(end.x.abs(), end.y.abs()), "sudut bukan 45: {end:?}");
    }

    #[test]
    fn kotak_dipaksa_sama_sisi_dengan_arah_dipertahankan() {
        let start = Point::new(50.0, 50.0);
        let end = ToolSettings::constrain_drag(
            EditorTool::Rectangle,
            start,
            Point::new(30.0, 55.0),
            true,
        );
        // Sisi terpanjang 20 px, arah tetap: x 50 - 20 = 30,
        // y 50 + 20 = 70.
        assert!(near(end.x, 30.0), "x {}, harus 50 - 20 = 30", end.x);
        assert!(near(end.y, 70.0), "y {}, harus 50 + 20 = 70", end.y);
    }

    #[test]
    fn tanpa_ctrl_koordinat_tidak_diubah() {
        let start = Point::new(5.0, 5.0);
        let raw = Point::new(37.0, 12.5);
        for tool in [
            EditorTool::Line,
            EditorTool::Arrow,
            EditorTool::Rectangle,
            EditorTool::Ellipse,
        ] {
            assert_eq!(ToolSettings::constrain_drag(tool, start, raw, false), raw);
        }
    }

    #[test]
    fn goresan_tangan_tidak_dikunci() {
        let start = Point::new(5.0, 5.0);
        let raw = Point::new(37.0, 12.5);
        for tool in [EditorTool::Pen, EditorTool::Highlighter] {
            assert_eq!(ToolSettings::constrain_drag(tool, start, raw, true), raw);
        }
    }
}

#[cfg(test)]
mod batch12_14_tests {
    use super::*;

    fn text_shape(x: f32, y: f32) -> Shape {
        Shape::Text {
            position: Point::new(x, y),
            text: "Halo".to_string(),
            font_size: 20.0,
            background: None,
            style: TextStyle::default(),
        }
    }

    #[test]
    fn text_box_flips_as_a_box_not_an_anchor() {
        // Audit example: text at x=10 in a 100 px canvas must land
        // with its whole box mirrored, not start at x=90.
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(text_shape(10.0, 10.0), Color::BLACK, 1.0);
        let (w, _) = text_extent("Halo", 20.0);
        doc.toggle_flip_horizontal();
        let object = &doc.objects()[0];
        let bounds = object.unrotated_bounds();
        assert!(
            (bounds.right() - (100.0 - 10.0 + 1.0)).abs() < 0.01,
            "right edge {} should mirror the old left edge",
            bounds.right()
        );
        assert!(bounds.x >= 0.0 && bounds.right() <= 101.0);
        assert!((bounds.width - (w + 2.0)).abs() < 0.01);
        // Direction mirrors too: reading direction now points left.
        assert_eq!(object.rotation_deg, 180.0);
        // Flipping back restores position and direction exactly.
        doc.toggle_flip_horizontal();
        let object = &doc.objects()[0];
        assert_eq!(object.rotation_deg, 0.0);
        assert!((object.unrotated_bounds().x - 9.0).abs() < 0.01);
    }

    #[test]
    fn text_rotates_with_document_and_keeps_centre() {
        let mut doc = EditorDocument::new(100, 50);
        doc.add_object(text_shape(10.0, 10.0), Color::BLACK, 1.0);
        let (w, h) = text_extent("Halo", 20.0);
        let centre_before = Point::new(10.0 + w / 2.0, 10.0 + h / 2.0);
        doc.rotate_cw();
        let object = &doc.objects()[0];
        assert_eq!(object.rotation_deg, 90.0);
        // Centre maps like any point: (x, y) -> (50 - y, x).
        let centre = object.center();
        assert!((centre.x - (50.0 - centre_before.y)).abs() < 0.01);
        assert!((centre.y - centre_before.x).abs() < 0.01);
        // Rotated AABB swaps width/height.
        let aabb = object.bounds();
        assert!((aabb.width - (h + 2.0)).abs() < 0.01);
        assert!((aabb.height - (w + 2.0)).abs() < 0.01);
    }

    #[test]
    fn object_rotation_deg_follows_document_transforms() {
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(
            Shape::Rectangle {
                rect: RectF::new(10.0, 10.0, 40.0, 20.0),
                filled: false,
            },
            Color::RED,
            2.0,
        );
        assert!(doc.rotate_selected(30.0, false));
        doc.rotate_cw();
        assert_eq!(doc.objects()[0].rotation_deg, 120.0);
        doc.toggle_flip_horizontal();
        assert_eq!(doc.objects()[0].rotation_deg, 60.0); // 180 - 120
        doc.toggle_flip_vertical();
        assert_eq!(doc.objects()[0].rotation_deg, 300.0); // -60
        doc.rotate_ccw();
        assert_eq!(doc.objects()[0].rotation_deg, 210.0);
    }

    #[test]
    fn censor_rotation_stays_zero_and_unoffered() {
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(
            Shape::Blur {
                rect: RectF::new(10.0, 10.0, 40.0, 20.0),
                radius: 8,
            },
            Color::BLACK,
            1.0,
        );
        assert!(!doc.rotate_selected(45.0, false));
        assert!(!doc.set_selected_rotation_live(45.0, false));
        doc.rotate_cw();
        assert_eq!(doc.objects()[0].rotation_deg, 0.0);
        // Rect corners still remap: 40x20 becomes 20x40.
        let bounds = doc.objects()[0].unrotated_bounds();
        assert!((bounds.width - 22.0).abs() < 0.01);
        assert!((bounds.height - 42.0).abs() < 0.01);
    }

    #[test]
    fn rotated_hit_test_and_selection() {
        let mut doc = EditorDocument::new(200, 200);
        let id = doc.add_object(
            Shape::Rectangle {
                rect: RectF::new(50.0, 90.0, 100.0, 20.0),
                filled: true,
            },
            Color::RED,
            1.0,
        );
        assert!(doc.rotate_selected(90.0, false));
        // Visual bar is now vertical around x=100: a point near the
        // top end hits, the old horizontal end misses.
        assert_eq!(doc.select_at(Point::new(100.0, 55.0)), Some(id));
        assert_eq!(doc.select_at(Point::new(55.0, 100.0)), None);
        let object = &doc.objects()[0];
        assert!(object.contains_point(Point::new(100.0, 145.0), 0.0));
        assert!(!object.contains_point(Point::new(145.0, 100.0), 0.0));
    }

    #[test]
    fn set_flip_noop_records_no_history() {
        let mut doc = EditorDocument::new(100, 100);
        doc.add_object(text_shape(10.0, 10.0), Color::BLACK, 1.0);
        let before = doc.revision();
        doc.set_flip(false, false);
        assert_eq!(doc.revision(), before);
        doc.set_scale(1.0);
        doc.set_padding(Padding::default());
        assert_eq!(doc.revision(), before);
    }

    #[test]
    fn resize_ctrl_snaps_and_shift_is_symmetric() {
        let bounds = RectF::new(0.0, 0.0, 100.0, 50.0);
        let anchor = Point::new(0.0, 0.0);
        let start = Point::new(100.0, 50.0);
        // Plain drag: exact factors, opposite corner anchored.
        let (fx, fy, a) = resize_factors(
            4,
            start,
            Point::new(137.0, 63.0),
            anchor,
            bounds,
            false,
            false,
        );
        assert!((fx - 1.37).abs() < 0.001 && (fy - 1.26).abs() < 0.001);
        assert_eq!(a, anchor);
        // Ctrl: resulting size snaps to a 5 px grid (135 x 65).
        let (fx, fy, _) = resize_factors(
            4,
            start,
            Point::new(137.0, 63.0),
            anchor,
            bounds,
            true,
            false,
        );
        assert!((100.0 * fx - 135.0).abs() < 0.01);
        assert!((50.0 * fy - 65.0).abs() < 0.01);
        // Shift: centre anchored, both sides grow equally.
        let (fx, fy, a) = resize_factors(
            4,
            start,
            Point::new(150.0, 75.0),
            anchor,
            bounds,
            false,
            true,
        );
        assert_eq!(a, bounds.center());
        assert!((fx - 2.0).abs() < 0.001 && (fy - 2.0).abs() < 0.001);
        // Edge handle locks the other axis.
        let (fx, fy, _) = resize_factors(
            1,
            Point::new(50.0, 0.0),
            Point::new(50.0, -25.0),
            Point::new(50.0, 50.0),
            bounds,
            false,
            false,
        );
        assert_eq!(fx, 1.0);
        assert!((fy - 1.5).abs() < 0.001);
    }

    #[test]
    fn pan_clamp_keeps_image_visible() {
        // 800x600 canvas, 400x300 image, 64 px must stay visible.
        let (x, y) = clamp_pan((10_000.0, -10_000.0), (800.0, 600.0), (400.0, 300.0), 64.0);
        // Origin x = 200 + pan <= 800 - 64; origin y = 150 + pan >= 64 - 300.
        assert!((200.0 + x - 736.0).abs() < 0.01);
        assert!((150.0 + y - (64.0 - 300.0)).abs() < 0.01);
        assert_eq!(
            clamp_pan((10.0, -5.0), (800.0, 600.0), (400.0, 300.0), 64.0),
            (10.0, -5.0)
        );
    }

    #[test]
    fn top_bar_992_fits_measured_indonesian_labels() {
        // Realistic galley widths at 14.5/15 px for the Indonesian
        // labels; widened buttons must still fit 972 px content
        // after shrink_to_fit, with Save fully visible.
        let mut layout = EditorTopBarLayout::for_available_width(972.0);
        layout.widen_to_fit(TopBarLabelWidths {
            menu: 86.0,
            save: 52.0,
            save_as: 128.0,
            copy: 42.0,
            copied: 98.0,
        });
        layout.shrink_to_fit(972.0);
        assert!(
            layout.required_content_width(true) <= 972.0,
            "needs {}",
            layout.required_content_width(true)
        );
        assert!(layout.save_as_width >= 128.0 + TOP_BAR_BUTTON_PADDING);
        assert!(layout.tool_width >= 24.0);
    }

    #[test]
    fn text_and_stamp_scale_use_geometric_mean() {
        let mut shape = text_shape(0.0, 0.0);
        shape.scale(Point::new(0.0, 0.0), 4.0, 1.0);
        match shape {
            Shape::Text { font_size, .. } => assert!((font_size - 40.0).abs() < 0.01),
            _ => panic!("text"),
        }
        let mut stamp = Shape::Stamp {
            center: Point::new(10.0, 10.0),
            radius: 20.0,
            kind: StampKind::Check,
        };
        stamp.scale(Point::new(0.0, 0.0), 4.0, 1.0);
        match stamp {
            Shape::Stamp { radius, .. } => assert!((radius - 40.0).abs() < 0.01),
            _ => panic!("stamp"),
        }
    }

    #[test]
    fn direction_transform_matches_audit_formulas() {
        // Flip H linear part, flip V, rotate CW.
        assert_eq!(
            transform_direction_deg(30.0, Point::new(-1.0, 0.0), Point::new(0.0, 1.0)),
            150.0
        );
        assert_eq!(
            transform_direction_deg(30.0, Point::new(1.0, 0.0), Point::new(0.0, -1.0)),
            330.0
        );
        assert_eq!(
            transform_direction_deg(30.0, Point::new(0.0, 1.0), Point::new(-1.0, 0.0)),
            120.0
        );
    }
}
