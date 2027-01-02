//! Draws the panel with Direct2D. All sizes are in device-independent pixels.
use crate::threads::{now, State, Thread};
use std::collections::HashMap;
use windows::core::{w, Result};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

pub const W: f32 = 340.0;
pub const HEAD: f32 = 56.0;
/// The pin button: left, top, right, bottom.
pub const PIN: [f32; 4] = [300.0, 14.0, 328.0, 42.0];
const CARD_H: f32 = 76.0;
const SECTION_H: f32 = 30.0;

const BG: u32 = 0x17181c;
const CARD: u32 = 0x23252b;
const TRACK: u32 = 0x31343c;
const TEXT: u32 = 0xf4f5f7;
const MUTED: u32 = 0x9a9ea8;
const AMBER: u32 = 0xffbe4d;
const RED: u32 = 0xff6b6b;
const GREEN: u32 = 0x5ad18a;
const BLUE: u32 = 0x6cb6ff;
const BADGES: [u32; 7] = [0x2f7f8f, 0x8a6a12, 0x6d4bb3, 0x3f7d4a, 0xa3495f, 0x3d65b0, 0x9a5530];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Normal,
    Bold,
    Icon,
}

/// What the panel shows.
pub enum Content {
    Loading,
    Threads(Vec<Thread>),
    Message(&'static str, &'static str, &'static str), // header, title, hint
}

pub struct View<'a> {
    pub content: &'a Content,
    pub folded: [bool; 3],
    pub display: crate::settings::Display,
    pub scroll: f32,
    pub pinned: bool,
    pub hover_pin: bool,
}

const LABELS: [&str; 3] = ["Working", "Done", "Other"];

fn group(t: &Thread) -> usize {
    if t.state.busy() { 0 } else if t.state == State::Done { 1 } else { 2 }
}

// Preserve the first appearance of each section in the sorted list.
fn sections(threads: &[Thread], folded: [bool; 3]) -> impl Iterator<Item = (usize, f32, usize)> {
    let mut counts = [0usize; 3];
    let mut order = [0usize; 3];
    let mut len = 0;
    for t in threads {
        let i = group(t);
        if counts[i] == 0 {
            order[len] = i;
            len += 1;
        }
        counts[i] += 1;
    }
    let mut y = 4.0;
    order.into_iter().take(len).map(move |i| {
        let top = y;
        y += SECTION_H + if folded[i] { 0.0 } else { counts[i] as f32 * CARD_H };
        (i, top, counts[i])
    })
}

pub fn body_height(content: &Content, folded: [bool; 3]) -> f32 {
    match content {
        Content::Threads(ts) if !ts.is_empty() => sections(ts, folded)
            .map(|(i, _, n)| SECTION_H + if folded[i] { 0.0 } else { CARD_H * n as f32 }).sum::<f32>() + 10.0,
        Content::Message(..) => 84.0,
        _ => 70.0,
    }
}

pub fn heading_at(content: &Content, folded: [bool; 3], at: f32) -> Option<usize> {
    let Content::Threads(ts) = content else { return None };
    sections(ts, folded).find(|(_, y, _)| (*y..*y + SECTION_H).contains(&at)).map(|row| row.0)
}

pub fn card_at(content: &Content, folded: [bool; 3], (x, y): (f32, f32), scroll: f32) -> Option<&str> {
    let Content::Threads(ts) = content else { return None };
    if y < HEAD || !(12.0..328.0).contains(&x) { return None }
    for (i, top, count) in sections(ts, folded) {
        let offset = y - HEAD + scroll - top - SECTION_H;
        if !folded[i] && (0.0..count as f32 * CARD_H).contains(&offset) && offset % CARD_H < 70.0 {
            let t = ts.iter().filter(|t| group(t) == i).nth((offset / CARD_H) as usize)?;
            return (!t.id.is_empty()).then_some(t.id.as_str());
        }
    }
    None
}

fn age(since: Option<i64>) -> String {
    let Some(since) = since else { return String::new() };
    match (now() - since) / 60_000 {
        m if m < 1 => "now".into(),
        m if m < 60 => format!("{m}m"),
        m if m < 600 => format!("{}h {}m", m / 60, m % 60),
        m if m < 2880 => format!("{}h", m / 60),
        m => format!("{}d", m / 1440),
    }
}

/// The words and colour at the top right of a card.
fn status(t: &Thread) -> (String, u32) {
    let (label, colour) = match t.state {
        State::Working => return (format!("Working {}", age(t.since)), BLUE),
        State::Waiting => return ("Waiting".into(), MUTED),
        State::Idle => return ("Not started".into(), MUTED),
        State::Needs => ("Needs you", AMBER),
        State::Failed => ("Failed", RED),
        State::Stopped => ("Stopped", MUTED),
        State::Done => ("Done", GREEN),
    };
    (format!("{label} \u{b7} {}", age(t.since)), colour)
}

fn initials(project: &str) -> String {
    let words: Vec<&str> = project.split([' ', '-']).filter(|w| w.starts_with(char::is_alphanumeric)).collect();
    let letters: String = match words[..] {
        [] => "?".into(),
        [word] => word.chars().take(2).collect(),
        [first, second, ..] => first.chars().take(1).chain(second.chars().take(1)).collect(),
    };
    letters.to_uppercase()
}

fn header(content: &Content) -> (String, u32) {
    let threads = match content {
        Content::Loading => return ("Loading...".into(), MUTED),
        Content::Message(status, ..) => return ((*status).into(), RED),
        Content::Threads(threads) => threads,
    };
    let needs = threads.iter().filter(|t| t.state == State::Needs).count();
    let working = threads.iter().filter(|t| t.state.busy()).count();
    if needs > 0 {
        (format!("{needs} waiting for you"), AMBER)
    } else if working > 0 {
        (format!("{working} working"), BLUE)
    } else {
        ("Nothing running".into(), GREEN)
    }
}

pub struct Painter {
    d2d: ID2D1Factory,
    write: IDWriteFactory,
    target: Option<ID2D1HwndRenderTarget>,
    formats: HashMap<(u32, Face), IDWriteTextFormat>,
}

impl Painter {
    pub fn new() -> Result<Self> {
        unsafe {
            Ok(Self {
                d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                target: None,
                formats: HashMap::new(),
            })
        }
    }

    pub fn paint(&mut self, window: HWND, view: &View) -> Result<()> {
        unsafe {
            let mut area = RECT::default();
            GetClientRect(window, &mut area)?;
            let size = D2D_SIZE_U { width: area.right.max(1) as u32, height: area.bottom.max(1) as u32 };
            if self.target.is_none() {
                let place = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd: window, pixelSize: size, ..Default::default() };
                self.target = Some(self.d2d.CreateHwndRenderTarget(&Default::default(), &place)?);
            }
            let target = self.target.clone().unwrap();
            let now = target.GetPixelSize();
            if (now.width, now.height) != (size.width, size.height) {
                target.Resize(&size)?;
            }
            let dpi = GetDpiForWindow(window) as f32;
            target.SetDpi(dpi, dpi);
            let height = size.height as f32 * 96.0 / dpi;

            target.BeginDraw();
            target.Clear(Some(&colour(BG)));
            let drawn = self.draw(&target, view, height);
            match target.EndDraw(None, None) {
                // the graphics driver restarted: start again on the next paint
                Err(e) if e.code() == D2DERR_RECREATE_TARGET => self.target = None,
                other => other?,
            }
            drawn
        }
    }

    fn draw(&mut self, target: &ID2D1HwndRenderTarget, view: &View, height: f32) -> Result<()> {
        let list = D2D_RECT_F { left: 0.0, top: HEAD, right: W, bottom: height };
        unsafe { target.PushAxisAlignedClip(&list, D2D1_ANTIALIAS_MODE_ALIASED) };
        let body = self.body(target, view, height);
        unsafe { target.PopAxisAlignedClip() };
        body?;

        self.text(target, 20.0, 28.0, 120.0, "Threads", 17, Face::Bold, TEXT)?;
        let (status, colour) = header(view.content);
        fill(target, [285.0, 25.0, 291.0, 31.0], 3.0, colour)?;
        self.right(target, 278.0, 28.0, &status, 11, MUTED)?;
        if view.pinned || view.hover_pin {
            fill(target, PIN, 7.0, if view.pinned { BLUE } else { TRACK })?;
        }
        let glyph = if view.pinned { "\u{e840}" } else { "\u{e718}" };
        self.icon(target, 314.0, 28.0, glyph, 13, if view.pinned { BG } else { MUTED })
    }

    fn body(&mut self, target: &ID2D1HwndRenderTarget, view: &View, height: f32) -> Result<()> {
        let top = HEAD - view.scroll;
        let threads = match view.content {
            Content::Loading => return Ok(()),
            Content::Message(_, title, hint) => {
                self.centre(target, HEAD + 22.0, title, 13, Face::Bold, TEXT)?;
                return self.centre(target, HEAD + 46.0, hint, 11, Face::Normal, MUTED);
            }
            Content::Threads(threads) if threads.is_empty() => {
                return self.centre(target, HEAD + 26.0, "No open threads", 12, Face::Normal, MUTED);
            }
            Content::Threads(threads) => threads,
        };
        for (i, start, count) in sections(threads, view.folded) {
            let y = top + start;
            self.text(target, 22.0, y + 15.0, 200.0, LABELS[i], 12, Face::Bold, MUTED)?;
            self.right(target, 298.0, y + 15.0, &count.to_string(), 12, MUTED)?;
            self.icon(target, 312.0, y + 15.5, if view.folded[i] { "\u{e76c}" } else { "\u{e70d}" }, 9, MUTED)?;
            if view.folded[i] { continue }
            for (index, t) in threads.iter().filter(|t| group(t) == i).enumerate() {
                let card_y = y + SECTION_H + index as f32 * CARD_H;
                if index > 0 && t.state.busy() && view.display.show_lines {
                    fill(target, [28.0, card_y - 3.5, W - 28.0, card_y - 2.5], 0.0, 0x414754)?;
                }
                self.card(target, card_y, height, t)?;
            }
        }

        let (shown, full) = (height - HEAD, body_height(view.content, view.folded));
        if full > shown + 0.5 {
            let thumb = (shown * shown / full).max(30.0);
            let at = HEAD + (shown - thumb) * view.scroll / (full - shown);
            fill(target, [W - 7.0, at, W - 4.0, at + thumb], 1.5, 0x4a4e59)?;
        }
        Ok(())
    }

    fn card(&mut self, target: &ID2D1HwndRenderTarget, y: f32, height: f32, t: &Thread) -> Result<()> {
        if y > height || y + CARD_H < HEAD {
            return Ok(()); // scrolled out of view
        }
        fill(target, [12.0, y, 328.0, y + 70.0], 10.0, CARD)?;
        let shade = BADGES[t.project.chars().map(|c| c as usize).sum::<usize>() % BADGES.len()];
        fill(target, [22.0, y + 9.0, 38.0, y + 25.0], 4.0, shade)?;
        let badge = [14.0, y + 9.0, 46.0, y + 25.0];
        self.write_in(target, badge, &initials(&t.project), 8, Face::Bold, TEXT, DWRITE_TEXT_ALIGNMENT_CENTER)?;

        let (label, tint) = status(t);
        let used = self.right(target, 318.0, y + 17.0, &label, 10, tint)?;
        self.text(target, 45.0, y + 17.0, 265.0 - used, &t.project, 11, Face::Normal, MUTED)?;
        self.text(target, 22.0, y + 38.0, 296.0, &t.title, 13, Face::Bold, TEXT)?;
        let mut used = 0.0;
        if t.helpers > 0 {
            let helpers = format!("{}/{} helpers", t.helpers_done, t.helpers);
            used = 8.0 + self.right(target, 318.0, y + 56.0, &helpers, 10, MUTED)?;
        }
        self.text(target, 22.0, y + 56.0, 296.0 - used, &t.detail, 10, Face::Normal, MUTED)
    }

    fn format(&mut self, size: u32, face: Face) -> Result<IDWriteTextFormat> {
        if let Some(format) = self.formats.get(&(size, face)) {
            return Ok(format.clone());
        }
        // both fonts come with Windows 10 and 11
        let family = if face == Face::Icon { w!("Segoe MDL2 Assets") } else { w!("Segoe UI") };
        let weight = if face == Face::Bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let format = unsafe {
            let format = self.write.CreateTextFormat(
                family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size as f32, w!("en-us"),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let dots = self.write.CreateEllipsisTrimmingSign(&format)?;
            let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
            format.SetTrimming(&trim, &dots)?;
            format
        };
        self.formats.insert((size, face), format.clone());
        Ok(format)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_in(
        &mut self, target: &ID2D1HwndRenderTarget, [left, top, right, bottom]: [f32; 4], text: &str, size: u32,
        face: Face, tint: u32, align: DWRITE_TEXT_ALIGNMENT,
    ) -> Result<()> {
        let format = self.format(size, face)?;
        let text = one_line(text);
        unsafe {
            format.SetTextAlignment(align)?;
            let brush = target.CreateSolidColorBrush(&colour(tint), None)?;
            let area = D2D_RECT_F { left, top, right, bottom };
            let options = D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
            target.DrawText(&text, &format, &area, &brush, options, DWRITE_MEASURING_MODE_NATURAL);
        }
        Ok(())
    }

    /// Left-aligned text centred on y, cut short with an ellipsis at the given width.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self, target: &ID2D1HwndRenderTarget, x: f32, y: f32, width: f32, text: &str, size: u32, face: Face,
        tint: u32,
    ) -> Result<()> {
        self.write_in(target, [x, y - 14.0, x + width, y + 14.0], text, size, face, tint, DWRITE_TEXT_ALIGNMENT_LEADING)
    }

    fn centre(
        &mut self, target: &ID2D1HwndRenderTarget, y: f32, text: &str, size: u32, face: Face, tint: u32,
    ) -> Result<()> {
        self.write_in(target, [12.0, y - 14.0, W - 12.0, y + 14.0], text, size, face, tint, DWRITE_TEXT_ALIGNMENT_CENTER)
    }

    fn icon(&mut self, target: &ID2D1HwndRenderTarget, x: f32, y: f32, glyph: &str, size: u32, tint: u32) -> Result<()> {
        let area = [x - 14.0, y - 14.0, x + 14.0, y + 14.0];
        // thin lines get coloured edges with ClearType
        unsafe { target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };
        let drawn = self.write_in(target, area, glyph, size, Face::Icon, tint, DWRITE_TEXT_ALIGNMENT_CENTER);
        unsafe { target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_DEFAULT) };
        drawn
    }

    /// Right-aligned text ending at x. Returns its width.
    fn right(
        &mut self, target: &ID2D1HwndRenderTarget, x: f32, y: f32, text: &str, size: u32, tint: u32,
    ) -> Result<f32> {
        let area = [x - 200.0, y - 14.0, x, y + 14.0];
        self.write_in(target, area, text, size, Face::Normal, tint, DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        let format = self.format(size, Face::Normal)?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            self.write.CreateTextLayout(&one_line(text), &format, 1000.0, 100.0)?.GetMetrics(&mut metrics)?;
        }
        Ok(metrics.width)
    }
}

fn one_line(text: &str) -> Vec<u16> {
    let start: String = text.replace("**", "").replace('`', "").chars().take(300).collect();
    start.split_whitespace().collect::<Vec<_>>().join(" ").encode_utf16().collect()
}

fn colour(rgb: u32) -> D2D1_COLOR_F {
    let part = |shift: u32| ((rgb >> shift) & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: part(16), g: part(8), b: part(0), a: 1.0 }
}

fn fill(target: &ID2D1HwndRenderTarget, [left, top, right, bottom]: [f32; 4], radius: f32, tint: u32) -> Result<()> {
    unsafe {
        let brush = target.CreateSolidColorBrush(&colour(tint), None)?;
        let rect = D2D_RECT_F { left, top, right, bottom };
        target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }, &brush);
    }
    Ok(())
}

#[test]
fn section_clicks_follow_sort_scroll_and_folding() {
    use crate::threads::{demo, sort_threads, Load};
    let Load::Threads(mut threads) = demo() else { panic!() };
    threads[1].id = "done".into();
    threads[5].id = "longest".into();
    for bottom in [false, true] {
        sort_threads(&mut threads, crate::settings::Display { bottom, longest_first: true, ..Default::default() });
        let list = Content::Threads(std::mem::take(&mut threads));
        let first = if bottom { 1 } else { 0 };
        let open = [false; 3];
        let hit = |y, scroll, folded| card_at(&list, folded, (40.0, HEAD + y), scroll);
        assert_eq!(heading_at(&list, open, 6.0), Some(first));
        assert_eq!(hit(6.0, 0.0, open), None);
        let y = 4.0 + SECTION_H;
        assert_eq!(hit(y - 10.0, 10.0, open), Some(if bottom { "done" } else { "longest" }));
        assert_eq!(hit(y + 71.0, 0.0, open), None);
        let mut folded = open;
        folded[first] = true;
        assert_eq!(heading_at(&list, folded, y), Some(if bottom { 2 } else { 1 }));
        assert_eq!(hit(y, 0.0, folded), None);
        assert_eq!(body_height(&list, [true; 3]), 10.0 + 3.0 * SECTION_H);
        let Content::Threads(ts) = list else { unreachable!() };
        threads = ts;
    }
}
