//! Outfit, the launcher's typeface: measuring, wrapping and drawing.

use crate::canvas::Canvas;
use crate::geometry::Point;
use crate::theme::Rgb;
use ab_glyph::{Font, FontRef, GlyphId, VariableFont, point};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;
use ttf_parser::gpos::{Device, PairAdjustment, PositioningSubtable};
use ttf_parser::gsub::{SingleSubstitution, SubstitutionSubtable};
use ttf_parser::opentype_layout::{LayoutTable, LookupSubtables};
use ttf_parser::{Face as Face_, Tag};

/// The weights of Outfit the overlays use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    /// 500: running text.
    Regular,
    /// 600: values, tabs and units.
    SemiBold,
    /// 700: group titles.
    Bold,
    /// 800: headings, the name and the large figures.
    Heading,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub face: Face,
    /// The em size, in design units.
    pub size: f32,
}

impl TextStyle {
    pub const fn new(face: Face, size: f32) -> Self {
        Self { face, size }
    }
}

const EM: f32 = 1000.0;
const CAP_HEIGHT: f32 = 700.0;

/// One weight, with what ab_glyph does not read from the font: figures of equal
/// width and the kerning in its GPOS table.
struct Weight {
    font: FontRef<'static>,
    digits: [GlyphId; 10],
    kern: HashMap<(GlyphId, GlyphId), f32>,
}

impl Weight {
    fn new(weight: f32) -> Self {
        const FILE: &[u8] = include_bytes!("../../../launcher/src/fonts/outfit.ttf");
        let mut font = FontRef::try_from_slice(FILE).expect("embedded overlay font");
        font.set_variation(b"wght", weight);
        let mut face = Face_::parse(FILE, 0).expect("embedded overlay font");
        face.set_variation(Tag::from_bytes(b"wght"), weight);
        let digits = std::array::from_fn(|i| {
            let plain = font.glyph_id((b'0' + i as u8) as char);
            tabular(&face, plain).unwrap_or(plain)
        });
        // The game's own texts are Latin-1.
        let glyphs: Vec<_> = (' '..='~').chain('\u{a0}'..='\u{ff}').map(|c| font.glyph_id(c)).chain(digits).collect();
        let mut kern = HashMap::new();
        for &left in &glyphs {
            for &right in &glyphs {
                if let Some(by) = kerning(&face, left, right).filter(|&by| by != 0.0) {
                    kern.insert((left, right), by);
                }
            }
        }
        Self { font, digits, kern }
    }

    fn glyph(&self, c: char) -> GlyphId {
        if c.is_ascii_digit() {
            return self.digits[usize::from(c as u8 - b'0')];
        }
        match self.font.glyph_id(c) {
            GlyphId(0) => self.font.glyph_id('?'),
            id => id,
        }
    }
}

fn lookups<'a>(table: &LayoutTable<'a>, feature: &[u8; 4]) -> impl Iterator<Item = LookupSubtables<'a>> {
    let table = *table;
    let found = table.features.into_iter().find(|f| f.tag == Tag::from_bytes(feature));
    found.into_iter().flat_map(|f| f.lookup_indices).filter_map(move |i| Some(table.lookups.get(i)?.subtables))
}

fn tabular(face: &Face_, glyph: GlyphId) -> Option<GlyphId> {
    let id = ttf_parser::GlyphId(glyph.0);
    lookups(&face.tables().gsub?, b"tnum").flat_map(|t| t.into_iter::<SubstitutionSubtable>()).find_map(|table| {
        let SubstitutionSubtable::Single(single) = table else { return None };
        let index = single.coverage().get(id)?;
        let to = match single {
            SingleSubstitution::Format1 { delta, .. } => id.0.wrapping_add_signed(delta),
            SingleSubstitution::Format2 { substitutes, .. } => substitutes.get(index)?.0,
        };
        Some(GlyphId(to))
    })
}

fn kerning(face: &Face_, left: GlyphId, right: GlyphId) -> Option<f32> {
    let (left, right) = (ttf_parser::GlyphId(left.0), ttf_parser::GlyphId(right.0));
    let tables = face.tables();
    // The first subtable that knows the pair decides, also with a zero.
    let value = lookups(&tables.gpos?, b"kern").flat_map(|t| t.into_iter::<PositioningSubtable>()).find_map(|table| {
        let PositioningSubtable::Pair(pair) = table else { return None };
        let index = pair.coverage().get(left)?;
        match pair {
            PairAdjustment::Format1 { sets, .. } => sets.get(index)?.get(right),
            PairAdjustment::Format2 { classes, matrix, .. } => matrix.get((classes.0.get(left), classes.1.get(right))),
        }
    })?.0;
    let vary = match value.x_advance_device {
        Some(Device::Variation(at)) => tables.gdef.and_then(|gdef| {
            gdef.glyph_variation_delta(at.outer_index, at.inner_index, face.variation_coordinates())
        }),
        _ => None,
    };
    Some(f32::from(value.x_advance) + vary.unwrap_or(0.0))
}

impl Face {
    fn weight(self) -> &'static Weight {
        static WEIGHTS: LazyLock<[Weight; 4]> = LazyLock::new(|| [500.0, 600.0, 700.0, 800.0].map(Weight::new));
        &WEIGHTS[self as usize]
    }
}

// Accumulate advances in font units. Rounding to output pixels only happens
// at paint time, so changing the output scale cannot change a line break.
#[derive(Clone, Copy)]
struct Pen {
    weight: &'static Weight,
    unit: f32,
    tracking: f32,
    previous: Option<GlyphId>,
    advance: f32,
}

impl Pen {
    fn new(style: TextStyle) -> Self {
        Self {
            weight: style.face.weight(),
            unit: style.size.max(0.0) / EM,
            tracking: if style.face == Face::Heading { -0.01 * EM } else { 0.0 },
            previous: None,
            advance: 0.0,
        }
    }

    fn width(&self) -> f32 {
        self.advance * self.unit
    }

    /// The glyph for `c` and where it starts.
    fn push(&mut self, c: char) -> (GlyphId, f32) {
        let id = self.weight.glyph(c);
        if let Some(previous) = self.previous.replace(id) {
            self.advance += self.weight.kern.get(&(previous, id)).unwrap_or(&0.0) + self.tracking;
        }
        let x = self.width();
        self.advance += self.weight.font.h_advance_unscaled(id);
        (id, x)
    }
}

/// The width `text` takes, in design units. Digits are all equally wide,
/// so a changing figure does not move what stands beside it.
pub fn measure(text: &str, style: TextStyle) -> f32 {
    let mut pen = Pen::new(style);
    for c in text.chars() {
        pen.push(c);
    }
    pen.width()
}

/// `text` in lines no wider than `width`, broken at spaces. At most
/// `most` lines; the last ends in an ellipsis when text is left over.
pub fn wrap(text: &str, style: TextStyle, width: f32, most: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() && lines.len() < most && width > 0.0 {
        if lines.len() + 1 == most {
            let line = fit(rest, style, width);
            if !line.is_empty() {
                lines.push(line);
            }
            break;
        }

        let mut pen = Pen::new(style);
        let mut end = rest.len();
        let mut space = None;
        for (i, c) in rest.char_indices() {
            if c.is_whitespace() {
                space = Some(i);
            }
            pen.push(c);
            if pen.width() > width {
                // A single long word can span lines. Never split a UTF-8 character.
                end = space.unwrap_or(i);
                break;
            }
        }
        if end == 0 {
            if measure("…", style) <= width {
                lines.push("…".to_owned());
            }
            break;
        }
        lines.push(rest[..end].trim_end().to_owned());
        rest = rest[end..].trim_start();
    }
    lines
}

/// `text`, cut with an ellipsis to fit `width`.
pub fn fit(text: &str, style: TextStyle, width: f32) -> String {
    if measure(text, style) <= width {
        return text.to_owned();
    }
    let mut pen = Pen::new(style);
    let mut cut = None;
    for (i, c) in text.char_indices() {
        let mut ending = pen;
        ending.push('…');
        if ending.width() > width {
            break;
        }
        cut = Some(i);
        pen.push(c);
    }
    cut.map(|end| format!("{}…", text[..end].trim_end())).unwrap_or_default()
}

/// The baseline that centres capitals and digits of `style` on `middle`.
pub fn baseline(middle: f32, style: TextStyle) -> f32 {
    middle + style.size * (CAP_HEIGHT / EM * 0.5)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    face: Face,
    size_bits: u32,
    glyph: GlyphId,
    quarter: u8,
}

#[derive(Default)]
struct Mask {
    left: i32,
    top: i32,
    width: usize,
    coverage: Vec<u8>,
}

impl Mask {
    fn rasterize(key: Key) -> Self {
        let font = &key.face.weight().font;
        // ab_glyph's scale is ascent minus descent, not the em size.
        let scale = f32::from_bits(key.size_bits) * font.height_unscaled() / EM;
        let glyph = key.glyph.with_scale_and_position(scale, point(f32::from(key.quarter) * 0.25, 0.0));
        let Some(outline) = font.outline_glyph(glyph) else {
            return Self::default(); // Spaces.
        };
        let bounds = outline.px_bounds();
        let width = bounds.width() as usize;
        let mut coverage = vec![0; width * bounds.height() as usize];
        outline.draw(|x, y, alpha| {
            coverage[y as usize * width + x as usize] = (alpha * 255.0).round() as u8;
        });
        Self { left: bounds.min.x as i32, top: bounds.min.y as i32, width, coverage }
    }

    fn paint(&self, canvas: &mut Canvas, x: i32, y: i32, colour: Rgb) {
        if self.width == 0 {
            return;
        }
        if canvas.translucent() {
            for (dy, row) in self.coverage.chunks_exact(self.width).enumerate() {
                let row_y = y.saturating_add(self.top + dy as i32);
                for (dx, &alpha) in row.iter().enumerate() {
                    if alpha != 0 {
                        canvas.back_glyph(x + self.left + dx as i32, row_y, alpha);
                    }
                }
            }
        }
        for (dy, row) in self.coverage.chunks_exact(self.width).enumerate() {
            let row_y = y.saturating_add(self.top + dy as i32);
            for (dx, &alpha) in row.iter().enumerate() {
                if alpha != 0 {
                    canvas.blend(x + self.left + dx as i32, row_y, colour, f32::from(alpha) / 255.0);
                }
            }
        }
    }
}

// The drawing worker reuses masks across panels and colours. Bound both
// memory at high resolutions and the number of tiny masks after resizes.
#[derive(Default)]
struct Cache {
    masks: HashMap<Key, Mask>,
    order: VecDeque<Key>,
    bytes: usize,
}

impl Cache {
    fn paint(&mut self, key: Key, canvas: &mut Canvas, x: i32, y: i32, colour: Rgb) {
        if let Some(mask) = self.masks.get(&key) {
            mask.paint(canvas, x, y, colour);
            return;
        }
        let mask = Mask::rasterize(key);
        mask.paint(canvas, x, y, colour);
        while self.order.len() >= 4096 || self.bytes + mask.coverage.len() > 4 * 1024 * 1024 {
            let Some(old) = self.order.pop_front() else { return };
            self.bytes -= self.masks.remove(&old).unwrap().coverage.len();
        }
        self.bytes += mask.coverage.len();
        self.order.push_back(key);
        self.masks.insert(key, mask);
    }
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

/// Draws `text` with its baseline's left end at `at`; its width.
pub(crate) fn draw(canvas: &mut Canvas, at: Point, text: &str, style: TextStyle, colour: Rgb) -> f32 {
    let scale = canvas.scale();
    let pixels = style.size * scale;
    // Reject invalid sizes before allocating raster buffers.
    if !(pixels > 0.0 && pixels <= 1024.0 && at.x.is_finite() && at.y.is_finite()) {
        return measure(text, style);
    }
    let y = (at.y * scale).round() as i32;
    let mut pen = Pen::new(style);
    CACHE.with_borrow_mut(|cache| {
        for c in text.chars() {
            let (glyph, offset) = pen.push(c);
            let quarters = ((at.x + offset) * scale * 4.0).round() as i32;
            let key = Key {
                face: style.face,
                size_bits: pixels.to_bits(),
                glyph,
                quarter: quarters.rem_euclid(4) as u8,
            };
            cache.paint(key, canvas, quarters.div_euclid(4), y, colour);
        }
    });
    pen.width()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Size;
    use Face::*;

    const FACES: [Face; 4] = [Regular, SemiBold, Bold, Heading];
    const BODY: TextStyle = TextStyle::new(Regular, 14.5);
    const WHITE: Rgb = Rgb([255; 3]);

    #[test]
    fn numbers_stay_put_and_letters_kern() {
        for face in FACES {
            let style = TextStyle::new(face, 15.5);
            for digit in 0..=9 {
                assert_eq!(measure(&format!("1{digit}.7 ms"), style), measure("10.7 ms", style));
            }
            assert!(measure("To", style) < measure("T", style) + measure("o", style));
            for c in "×°…’“”–↑↓←→".chars() {
                assert_ne!(face.weight().font.glyph_id(c).0, 0);
            }
        }
    }

    #[test]
    fn draw_keeps_design_advances_at_every_scale() {
        let sample = "AV 61 FPS ↑↓←→ 1280×720 65° café…";
        for scale in [0.82, 1.0, 1.375, 3.0] {
            let mut canvas = Canvas::new(Size::new(320.0, 64.0), scale, Rgb::default());
            for face in FACES {
                for size in [0.25, 13.5, 50.0, 128.0] {
                    let style = TextStyle::new(face, size);
                    let at = Point::new(-0.25, baseline(24.0, style));
                    assert_eq!(canvas.text(at, sample, style, WHITE), measure(sample, style));
                }
            }
        }
    }

    #[test]
    fn capitals_and_digits_centre_on_the_requested_row() {
        for face in FACES {
            let style = TextStyle::new(face, 32.0);
            let mut canvas = Canvas::new(Size::new(80.0, 48.0), 1.0, Rgb::default());
            canvas.text(Point::new(5.0, baseline(24.0, style)), "H0", style, WHITE);
            let picture = canvas.finish(0.0);
            let mut ink = picture.pixels.chunks_exact(80).enumerate()
                .filter(|(_, row)| row.iter().any(|p| p[0] > 127));
            let top = ink.next().unwrap().0;
            let bottom = ink.next_back().unwrap().0 + 1;
            assert!((top + bottom).abs_diff(48) <= 2);
        }
    }

    #[test]
    fn wrap_and_fit_respect_both_limits() {
        let width = measure("GPU in use", BODY);
        assert_eq!(wrap("GPU in use now", BODY, width, 2), ["GPU in use", "now"]);
        let lines = wrap("GPU in use with frame generation enabled", BODY, width, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'));
        assert!(lines.iter().all(|line| measure(line, BODY) <= width));
        let word = "résolution×résolution";
        let lines = wrap(word, BODY, width, 10);
        assert_eq!(lines.concat(), word);
        assert!(lines.iter().all(|line| measure(line, BODY) <= width));
        assert_eq!(fit("café now", BODY, measure("café…", BODY)), "café…");
        assert_eq!(fit(word, BODY, measure("…", BODY)), "…");
        assert_eq!(fit("GPU", BODY, 0.5), "");
        assert!(wrap("GPU", BODY, width, 0).is_empty());
    }

    #[test]
    fn empty_text_and_visible_fallbacks() {
        assert_eq!(measure("", BODY), 0.0);
        assert!(fit("", BODY, 20.0).is_empty());
        assert!(wrap("", BODY, 20.0, 1).is_empty());
        let render = |text| {
            let mut canvas = Canvas::new(Size::new(30.0, 30.0), 1.0, Rgb::default());
            canvas.text(Point::new(5.0, 20.0), text, BODY, WHITE);
            canvas.finish(0.0).pixels
        };
        assert_eq!(render("🐈"), render("?"));
        assert_ne!(render("🐈"), render(""));
        assert_ne!(render("←"), render("→"));
        assert_ne!(render("→"), render("?"));
    }
}
