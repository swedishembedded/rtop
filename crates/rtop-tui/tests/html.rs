// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for reviewable screenshots of
// terminal interfaces for its clients. If your team needs expertise in
// documenting and visually testing terminal software then you can procure
// our services by sending an email to info@swedishembedded.com.

//! The HTML screenshot of a terminal buffer: colours, emphasis, runs of equal
//! cells, wide characters and escaping.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use rtop_tui::html::buffer_to_html;

/// The `<pre>` body of a page.
fn body(html: &str) -> &str {
    let a = html.find("<pre>").unwrap() + 5;
    let b = html.find("</pre>").unwrap();
    &html[a..b]
}

fn page(buf: &Buffer) -> String {
    body(&buffer_to_html(buf, "t")).to_owned()
}

fn span(fg: &str, bg: &str, extra: &str, text: &str) -> String {
    format!("<span style=\"color:{fg};background:{bg}{extra}\">{text}</span>")
}

const TEXT: &str = "#d6dbe6";
const BG: &str = "#101218";

#[test]
fn the_page_carries_its_title_and_the_theme_background() {
    let html = buffer_to_html(&Buffer::empty(Rect::new(0, 0, 1, 1)), "a <b> & c");
    assert!(html.starts_with("<!doctype html><html><head><meta charset=\"utf-8\">"));
    assert!(
        html.contains("<title>a &lt;b&gt; &amp; c</title>"),
        "{html}"
    );
    assert!(html.contains("html,body{margin:0;background:#101218}"));
    assert!(html.contains("white-space:pre"));
    assert!(html.ends_with("</pre></body></html>"));
}

#[test]
fn default_colours_become_the_theme_and_equal_cells_share_a_span() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 3, 2));
    buf.set_string(0, 0, "ab", Style::default());
    assert_eq!(
        page(&buf),
        format!(
            "{}\n{}\n",
            span(TEXT, BG, "", "ab "),
            span(TEXT, BG, "", "   ")
        )
    );
}

#[test]
fn a_change_of_look_starts_a_new_span_and_the_last_run_of_a_row_is_written() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
    buf.set_string(0, 0, "ab", Style::default().fg(Color::Rgb(1, 2, 3)));
    buf.set_string(
        2,
        0,
        "cd",
        Style::default()
            .fg(Color::Rgb(1, 2, 3))
            .bg(Color::Rgb(4, 5, 6)),
    );
    assert_eq!(
        page(&buf),
        format!(
            "{}{}\n",
            span("#010203", BG, "", "ab"),
            span("#010203", "#040506", "", "cd")
        )
    );
}

#[test]
fn emphasis_and_reversed_video_are_written_as_css() {
    let cases = [
        (Modifier::BOLD, span(TEXT, BG, ";font-weight:700", "x")),
        (
            Modifier::UNDERLINED,
            span(TEXT, BG, ";text-decoration:underline", "x"),
        ),
        (
            Modifier::BOLD | Modifier::UNDERLINED,
            span(TEXT, BG, ";font-weight:700;text-decoration:underline", "x"),
        ),
        // Reversed swaps the two colours.
        (Modifier::REVERSED, span(BG, TEXT, "", "x")),
        // Other emphasis is not drawn.
        (Modifier::ITALIC | Modifier::DIM, span(TEXT, BG, "", "x")),
    ];
    for (m, want) in cases {
        let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
        buf.set_string(0, 0, "x", Style::default().add_modifier(m));
        assert_eq!(page(&buf), format!("{want}\n"), "{m:?}");
    }
    // Reversed with explicit colours swaps those.
    let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
    buf.set_string(
        0,
        0,
        "x",
        Style::default()
            .fg(Color::Red)
            .bg(Color::Blue)
            .add_modifier(Modifier::REVERSED),
    );
    assert_eq!(
        page(&buf),
        format!("{}\n", span("#2472c8", "#cd3131", "", "x"))
    );
}

#[test]
fn every_terminal_colour_has_its_rgb() {
    for (c, want) in [
        (Color::Black, "#000000"),
        (Color::Red, "#cd3131"),
        (Color::Green, "#0dbc79"),
        (Color::Yellow, "#e5e510"),
        (Color::Blue, "#2472c8"),
        (Color::Magenta, "#bc3fbc"),
        (Color::Cyan, "#11a8cd"),
        (Color::Gray, "#cccccc"),
        (Color::DarkGray, "#767676"),
        (Color::LightRed, "#f14c4c"),
        (Color::LightGreen, "#23d18b"),
        (Color::LightYellow, "#f5f543"),
        (Color::LightBlue, "#3b8eea"),
        (Color::LightMagenta, "#d670d6"),
        (Color::LightCyan, "#29b8db"),
        (Color::White, "#e5e5e5"),
        (Color::Indexed(0x2a), "#2a2a2a"),
        (Color::Rgb(255, 0, 16), "#ff0010"),
    ] {
        let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
        buf.set_string(0, 0, "x", Style::default().fg(c));
        assert_eq!(
            page(&buf),
            format!("{}\n", span(want, BG, "", "x")),
            "{c:?}"
        );
    }
}

#[test]
fn text_is_escaped_and_wide_characters_cover_their_second_cell() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
    buf.set_string(0, 0, "<&>日a", Style::default());
    assert_eq!(
        page(&buf),
        format!("{}\n", span(TEXT, BG, "", "&lt;&amp;&gt;日a"))
    );
    // A cell without a symbol is a blank.
    let mut buf = Buffer::empty(Rect::new(0, 0, 2, 1));
    buf[(0, 0)].set_symbol("");
    buf[(1, 0)].set_symbol("z");
    assert_eq!(page(&buf), format!("{}\n", span(TEXT, BG, "", " z")));
}

#[test]
fn a_buffer_not_at_the_origin_is_drawn_from_its_own_corner() {
    let mut buf = Buffer::empty(Rect::new(5, 7, 2, 2));
    buf.set_string(5, 7, "ab", Style::default());
    buf.set_string(5, 8, "cd", Style::default().fg(Color::Rgb(9, 9, 9)));
    assert_eq!(
        page(&buf),
        format!(
            "{}\n{}\n",
            span(TEXT, BG, "", "ab"),
            span("#090909", BG, "", "cd")
        )
    );
}

#[test]
fn an_empty_buffer_is_an_empty_page_body() {
    assert_eq!(page(&Buffer::empty(Rect::new(0, 0, 0, 0))), "");
    assert_eq!(page(&Buffer::empty(Rect::new(0, 0, 0, 2))), "\n\n");
}
