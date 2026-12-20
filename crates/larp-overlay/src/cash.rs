//! The F1 Cash Mod Menu overlay panel (`VODKA - AMD · by Momenzi`).

use crate::canvas::{Canvas, Picture};
use crate::geometry::{Point, Rect, Size};
use crate::text::{Face, TextStyle, baseline, fit, measure};
use crate::theme::{Rgb, Theme};
use crate::{KeyHint, count, widgets};

pub const SIZE: Size = Size::new(460.0, 292.0);
pub const PRESETS: [i64; 5] = [100, 500, 1_000, 5_000, 10_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CashTone {
    #[default]
    Muted,
    Ok,
    Warn,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashView {
    /// Current player wallet balance, when known (in the 3D world).
    pub wallet: Option<i64>,
    /// Digits currently typed by the user (e.g. `"100"`).
    pub digits: String,
    /// `true` to subtract from wallet (`pay_out`), `false` to add (`pay_credit`).
    pub subtract: bool,
    /// Feedback line shown below the input box.
    pub status: String,
    pub status_tone: CashTone,
}

impl Default for CashView {
    fn default() -> Self {
        Self {
            wallet: None,
            digits: "100".into(),
            subtract: false,
            status: "Unesi iznos (0-9) i pritisni Enter".into(),
            status_tone: CashTone::Muted,
        }
    }
}

pub fn format_dollars(value: i64) -> String {
    if value < 0 {
        format!("-${}", count(value.unsigned_abs()))
    } else {
        format!("${}", count(value as u64))
    }
}

fn format_digits_display(digits: &str) -> String {
    if digits.is_empty() {
        return String::new();
    }
    match digits.parse::<u64>() {
        Ok(v) => count(v),
        Err(_) => digits.to_owned(),
    }
}

fn left(c: &mut Canvas, x: f32, y: f32, text: &str, style: TextStyle, colour: Rgb) -> f32 {
    x + c.text(Point::new(x, baseline(y, style)), text, style, colour)
}

fn right(c: &mut Canvas, x: f32, y: f32, text: &str, style: TextStyle, colour: Rgb) -> f32 {
    let start = x - measure(text, style);
    left(c, start, y, text, style, colour);
    start
}

impl CashView {
    pub fn size(&self) -> Size {
        SIZE
    }

    pub fn draw(&self, theme: &Theme, scale: f32) -> Picture {
        self.draw_with_opacity(theme, scale, 92)
    }

    pub fn draw_with_opacity(&self, t: &Theme, scale: f32, opacity: u32) -> Picture {
        let mut canvas = Canvas::panel(SIZE, scale, t.bg, opacity.max(85));
        let pad = 20.0;
        let inner_w = SIZE.width - pad * 2.0;

        // Top AMD accent strip.
        canvas.fill(Rect::new(0.0, 0.0, SIZE.width, 3.0), t.accent);

        // Header: Red V logo + VODKA - AMD / by Momenzi + Cash Mod Menu badge.
        let logo_size = 28.0;
        widgets::logo(&mut canvas, t, Point::new(pad, 16.0), logo_size);
        let text_x = pad + logo_size + 10.0;
        let brand = TextStyle::new(Face::ItalicBlack, 16.0);
        let sub = TextStyle::new(Face::SemiBold, 11.5);
        let badge = TextStyle::new(Face::SemiBold, 13.0);
        let mid = left(&mut canvas, text_x, 23.5, "VODKA ", brand, t.fg);
        left(&mut canvas, mid, 23.5, "- AMD", brand, t.accent);
        left(&mut canvas, text_x, 38.5, "by Momenzi", sub, t.muted);
        right(&mut canvas, SIZE.width - pad, 23.5, "CASH MOD MENU", badge, t.fg);
        right(&mut canvas, SIZE.width - pad, 38.5, "F1", sub, t.accent);

        canvas.fill(Rect::new(pad, 54.0, inner_w, 1.0), t.line);

        // Current Wallet balance row.
        let label_style = TextStyle::new(Face::SemiBold, 14.0);
        let balance_style = TextStyle::new(Face::Bold, 20.0);
        left(&mut canvas, pad, 76.0, "Trenutni Wallet", label_style, t.muted);
        let wallet_text = match self.wallet {
            Some(v) => format_dollars(v),
            None => "--".into(),
        };
        right(&mut canvas, SIZE.width - pad, 76.0, &wallet_text, balance_style, t.fg);

        // Amount input field.
        let box_rect = Rect::new(pad, 98.0, inner_w, 54.0);
        canvas.surface(box_rect, 8.0, t.surface);
        canvas.outline(box_rect, 8.0, 1.5, t.accent);

        let sign_style = TextStyle::new(Face::Bold, 24.0);
        let amount_style = TextStyle::new(Face::Bold, 26.0);
        let mode_style = TextStyle::new(Face::SemiBold, 12.5);
        let cy = box_rect.center().y;

        let (sign_str, sign_col, mode_str) = if self.subtract {
            ("-", t.danger, "ODUZMI")
        } else {
            ("+", t.ok, "DODAJ")
        };
        let x_dollar = left(&mut canvas, box_rect.x + 14.0, cy, sign_str, sign_style, sign_col) + 4.0;
        let x_val = left(&mut canvas, x_dollar, cy, "$", sign_style, t.accent) + 4.0;

        if self.digits.is_empty() {
            let placeholder = TextStyle::new(Face::Regular, 18.0);
            left(&mut canvas, x_val, cy, "Unesi iznos...", placeholder, t.subtle);
        } else {
            let shown = format!("{}_", format_digits_display(&self.digits));
            let avail = (box_rect.right() - x_val - 74.0).max(20.0);
            let fitted = fit(&shown, amount_style, avail);
            left(&mut canvas, x_val, cy, &fitted, amount_style, t.fg);
        }
        right(&mut canvas, box_rect.right() - 14.0, cy, mode_str, mode_style, sign_col);

        // Quick preset pills ($100, $500, $1,000, $5,000, $10,000).
        let current_amount = self.digits.parse::<i64>().ok();
        let pill_gap = 8.0;
        let pill_w = (inner_w - pill_gap * (PRESETS.len() as f32 - 1.0)) / PRESETS.len() as f32;
        let pill_y = 164.0;
        let pill_h = 28.0;
        let pill_style = TextStyle::new(Face::SemiBold, 12.5);
        for (i, &preset) in PRESETS.iter().enumerate() {
            let rx = pad + i as f32 * (pill_w + pill_gap);
            let pr = Rect::new(rx, pill_y, pill_w, pill_h);
            let active = current_amount == Some(preset);
            if active {
                canvas.surface(pr, 5.0, t.accent);
            } else {
                canvas.surface(pr, 5.0, t.panel);
                canvas.outline(pr, 5.0, 1.0, t.line_strong);
            }
            let text = format_dollars(preset);
            let tw = measure(&text, pill_style);
            let tx = pr.center().x - tw / 2.0;
            let colour = if active { t.on_accent } else { t.muted };
            left(&mut canvas, tx, pr.center().y, &text, pill_style, colour);
        }

        // Status / feedback row.
        let status_style = TextStyle::new(Face::SemiBold, 13.5);
        let status_col = match self.status_tone {
            CashTone::Muted => t.muted,
            CashTone::Ok => t.ok,
            CashTone::Warn => t.warn,
            CashTone::Danger => t.danger,
        };
        let status_text = fit(&self.status, status_style, inner_w);
        left(&mut canvas, pad, 214.0, &status_text, status_style, status_col);

        canvas.fill(Rect::new(pad, 236.0, inner_w, 1.0), t.line);

        // Footer key hints.
        let hints = [
            KeyHint { keys: vec!["0-9".into()], action: "Iznos".into() },
            KeyHint { keys: vec!["Enter".into()], action: "Potvrdi".into() },
            KeyHint { keys: vec!["-".into()], action: "+/-".into() },
            KeyHint { keys: vec!["Esc".into()], action: "Zatvori".into() },
        ];
        let mut hx = pad;
        let hy = 264.0;
        for hint in &hints {
            hx += widgets::key_hint(&mut canvas, t, Point::new(hx, hy), hint) + 12.0;
        }

        canvas.outline(Rect::new(0.0, 0.0, SIZE.width, SIZE.height), 10.0, 1.0, t.line);
        canvas.finish(10.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cash_view_draws_non_empty_picture() {
        let theme = Theme::parse("");
        let view = CashView {
            wallet: Some(246),
            digits: "100".into(),
            subtract: false,
            status: "+$100 dodano! (Wallet: $246)".into(),
            status_tone: CashTone::Ok,
        };
        let pic = view.draw(&theme, 1.0);
        assert_eq!(pic.width, SIZE.width as u32);
        assert_eq!(pic.height, SIZE.height as u32);
        assert!(pic.pixels.iter().any(|&p| p != [0, 0, 0]));
    }

    #[test]
    fn format_dollars_formats_positive_and_negative() {
        assert_eq!(format_dollars(0), "$0");
        assert_eq!(format_dollars(100), "$100");
        assert_eq!(format_dollars(250000), "$250,000");
        assert_eq!(format_dollars(-1500), "-$1,500");
    }
}
