// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Renders a terminal buffer as a standalone HTML page, used to turn
//! headless frames into screenshots (`make shots`) for visual review and
//! documentation.

use std::fmt::Write;

use ratatui::buffer::{Buffer, Cell};
use ratatui::style::{Color, Modifier};

use crate::theme;

fn css(c: Color, fallback: Color) -> String {
    let c = if c == Color::Reset { fallback } else { c };
    let (r, g, b) = match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::Red => (205, 49, 49),
        Color::Green => (13, 188, 121),
        Color::Yellow => (229, 229, 16),
        Color::Blue => (36, 114, 200),
        Color::Magenta => (188, 63, 188),
        Color::Cyan => (17, 168, 205),
        Color::Gray => (204, 204, 204),
        Color::DarkGray => (118, 118, 118),
        Color::LightRed => (241, 76, 76),
        Color::LightGreen => (35, 209, 139),
        Color::LightYellow => (245, 245, 67),
        Color::LightBlue => (59, 142, 234),
        Color::LightMagenta => (214, 112, 214),
        Color::LightCyan => (41, 184, 219),
        Color::White => (229, 229, 229),
        Color::Indexed(i) => (i, i, i),
        Color::Reset => (0, 0, 0),
    };
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn escape(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            c => out.push(c),
        }
    }
}

/// How a run of cells looks in the page.
#[derive(Debug, PartialEq, Eq)]
struct Look {
    fg: String,
    bg: String,
    bold: bool,
    underline: bool,
}

impl Look {
    fn of(cell: &Cell) -> Look {
        let (mut fg, mut bg) = (css(cell.fg, theme::TEXT), css(cell.bg, theme::BG));
        if cell.modifier.contains(Modifier::REVERSED) {
            std::mem::swap(&mut fg, &mut bg);
        }
        Look {
            fg,
            bg,
            bold: cell.modifier.contains(Modifier::BOLD),
            underline: cell.modifier.contains(Modifier::UNDERLINED),
        }
    }

    /// `text` in this look, as one span.
    fn write(&self, text: &str, body: &mut String) {
        let _ = write!(
            body,
            "<span style=\"color:{};background:{}{}{}\">",
            self.fg,
            self.bg,
            if self.bold { ";font-weight:700" } else { "" },
            if self.underline {
                ";text-decoration:underline"
            } else {
                ""
            }
        );
        escape(text, body);
        body.push_str("</span>");
    }
}

/// `title` goes into `<title>`; the page is sized to the buffer.
pub fn buffer_to_html(buf: &Buffer, title: &str) -> String {
    let area = buf.area;
    let mut body = String::new();
    for y in 0..area.height {
        // Cells that look alike are one span.
        let mut run: Option<(Look, String)> = None;
        let mut skip = 0;
        for x in 0..area.width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let cell = &buf[(area.x + x, area.y + y)];
            let sym = cell.symbol();
            // A wide character covers the cells after it.
            skip = unicode_width::UnicodeWidthStr::width(sym).saturating_sub(1);
            let sym = if sym.is_empty() { " " } else { sym };
            let look = Look::of(cell);
            match &mut run {
                Some((l, text)) if *l == look => text.push_str(sym),
                _ => {
                    if let Some((l, text)) = run.replace((look, sym.to_owned())) {
                        l.write(&text, &mut body);
                    }
                }
            }
        }
        if let Some((l, text)) = run {
            l.write(&text, &mut body);
        }
        body.push('\n');
    }
    let mut t = String::new();
    escape(title, &mut t);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{t}</title><style>\
         html,body{{margin:0;background:{bg}}}\
         pre{{margin:0;padding:12px;font-family:'DejaVu Sans Mono','Cascadia Mono','JetBrains Mono',monospace;font-size:14px;line-height:16px;letter-spacing:0;white-space:pre;display:inline-block}}\
         span{{display:inline-block;height:16px;vertical-align:top}}</style></head><body><pre>{body}</pre></body></html>",
        bg = css(theme::BG, theme::BG)
    )
}
