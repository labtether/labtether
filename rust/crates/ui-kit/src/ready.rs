//! Idle GPU pre-warmer for pipelines, built-in SVG icons, and type-scale glyphs.
//!
//! First-time glyph rasterization and SVG atlas uploads add 2–7 ms to a page's first visit.
//! After Frame 1 settles, this helper warms a fixed, compile-time list in <= 2 ms slices during
//! idle gaps (>= 40 ms after any mouse or keyboard input) behind a zero-sized clip mask, then
//! stops completely. No user text, secret, hostname, or dynamic string ever enters it.

use std::time::Duration;

use gpui::{
    App, BorderStyle, Bounds, BoxShadow, ContentMask, Context, DispatchPhase, Entity, FontWeight,
    Hsla, IntoElement, MouseDownEvent, MouseUpEvent, Pixels, Point, Render, SharedString, Styled,
    Subscription, Task, TransformationMatrix, UnderlineStyle, Window, black, canvas, deferred,
    point, px, quad, size,
};

use crate::color::solid;
use crate::icons::Icon;
use crate::text::MONO_FONT;
use crate::tokens::{Palette, light_theme_in_use, theme};

/// Max time spent warming in one idle frame so an incoming input stays within 8 ms.
const EACH: Duration = Duration::from_millis(2);
/// Pause between warm-up slices.
const BREATH: Duration = Duration::from_millis(10);
/// Wait after Frame 1 before starting warm-up so cold startup pays zero overhead.
const FIRST: Duration = Duration::from_millis(150);
/// Quiet gap required after any press or keystroke before warming resumes.
const REST: Duration = Duration::from_millis(40);
/// Too faint for a display to show while still compiling GPU shader pipelines.
const UNSEEN: f32 = 0.001;
const PIPELINE_BOX: Pixels = px(64.0);

const PIPELINES: [fn(Bounds<Pixels>, &mut Window); 4] = [
    |bounds, window| window.paint_drop_shadows(bounds, px(1.0).into(), &[shade(false)]),
    |bounds, window| {
        let ink = black().opacity(UNSEEN);
        window.paint_quad(quad(bounds, px(1.0), ink, px(1.0), ink, BorderStyle::Solid));
    },
    |bounds, window| window.paint_inset_shadows(bounds, px(1.0).into(), &[shade(true)]),
    |bounds, window| {
        let line = UnderlineStyle {
            thickness: px(1.0),
            color: Some(black().opacity(UNSEEN)),
            wavy: false,
        };
        window.paint_underline(bounds.origin, bounds.size.width, &line);
    },
];

fn shade(inset: bool) -> BoxShadow {
    BoxShadow {
        color: black().opacity(UNSEEN),
        offset: Point::default(),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset,
    }
}

/// Fixed ASCII character batches ordered from most common to least common.
const LETTERS: [&str; 5] = [
    "etaoinsrhdlu",
    "cmfpgwybvkxjqz",
    "0123456789:.,%",
    "BDRSNLCTFAPMHO",
    "GIUVWEYJKQXZ/()-_?&",
];

type Ink = (f32, FontWeight, fn(&Palette) -> Hsla, bool);

/// LabTether's exact type scale (`text.rs`), commonest styles first.
const INKS: [Ink; 9] = [
    (14.0, FontWeight::NORMAL, |p| solid(p.text), false),
    (14.0, FontWeight::MEDIUM, |p| solid(p.text), false),
    (13.0, FontWeight::NORMAL, |p| solid(p.text3), false),
    (12.0, FontWeight::MEDIUM, |p| solid(p.text3), false),
    (14.0, FontWeight::SEMIBOLD, |p| solid(p.text), false),
    (16.0, FontWeight::SEMIBOLD, |p| solid(p.text), false),
    (24.0, FontWeight::SEMIBOLD, |p| solid(p.text), false),
    (20.0, FontWeight::MEDIUM, |p| solid(p.text), false),
    (12.0, FontWeight::NORMAL, |p| solid(p.text), true),
];

/// Icon sizes actually drawn across the shell (16px nav/row/button icons + 12px sort arrows).
const SMALL_ICONS: [(Icon, f32); 2] = [(Icon::Up, 12.0), (Icon::ArrowDown, 12.0)];

#[derive(Default)]
struct Ready {
    font: SharedString,
    made_for: Option<(u32, bool, SharedString)>,
    next: usize,
    due: bool,
    input_seq: u64,
    keys: Option<Subscription>,
    wake: Option<Task<()>>,
}

impl Ready {
    fn note_input(&mut self, cx: &mut Context<Self>) {
        self.input_seq = self.input_seq.wrapping_add(1);
        self.due = false;
        if self.next < whole_list() {
            self.schedule(REST, cx);
        }
    }

    fn schedule(&mut self, after: Duration, cx: &mut Context<Self>) {
        let expected_seq = self.input_seq;
        let timer = cx.background_executor().timer(after);
        self.wake = Some(cx.spawn(async move |ready, cx| {
            timer.await;
            let _ = ready.update(cx, |ready, cx| {
                if ready.input_seq == expected_seq && ready.next < whole_list() {
                    ready.due = true;
                    cx.notify();
                }
            });
        }));
    }
}

fn watch_mouse(ready: &Entity<Ready>, window: &mut Window) {
    let bump = |ready: &Entity<Ready>| {
        let ready = ready.downgrade();
        move |phase: DispatchPhase, cx: &mut App| {
            if phase.capture() {
                let _ = ready.update(cx, |ready, cx| ready.note_input(cx));
            }
        }
    };
    let (down, up) = (bump(ready), bump(ready));
    window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| down(phase, cx));
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| up(phase, cx));
}

impl Render for Ready {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = cx.entity();
        let list = canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                let scale_bits = window.scale_factor().to_bits();
                let light = light_theme_in_use();
                let state = ready.update(cx, |ready, cx| {
                    let key = (scale_bits, light, ready.font.clone());
                    if ready.made_for.as_ref() != Some(&key) {
                        ready.made_for = Some(key);
                        ready.next = 0;
                        ready.due = false;
                        ready.keys = Some(cx.observe_keystrokes(|ready, _, _, cx| {
                            ready.note_input(cx);
                        }));
                        ready.schedule(FIRST, cx);
                    }
                    if ready.next >= whole_list() {
                        return None;
                    }
                    Some((
                        std::mem::take(&mut ready.due),
                        ready.next,
                        ready.font.clone(),
                    ))
                });
                let Some((due, from, font)) = state else {
                    return;
                };
                watch_mouse(&ready, window);
                if !due {
                    return;
                }
                let done = if let Some(draw) = PIPELINES.get(from) {
                    let corner = Bounds::new(Point::default(), size(PIPELINE_BOX, PIPELINE_BOX));
                    draw(corner, window);
                    from + 1
                } else {
                    let nowhere = ContentMask {
                        bounds: Bounds::default(),
                    };
                    window.with_content_mask(Some(nowhere), |window| {
                        warm_slice(from, &font, window, cx)
                    })
                };
                ready.update(cx, |ready, cx| {
                    ready.next = done;
                    if done < whole_list() {
                        ready.schedule(BREATH, cx);
                    } else {
                        ready.keys = None;
                        ready.wake = None;
                    }
                });
            },
        )
        .absolute()
        .size_0();
        deferred(list).with_priority(usize::MAX)
    }
}

const fn icon_count() -> usize {
    Icon::ALL.len() + SMALL_ICONS.len()
}

const fn whole_list() -> usize {
    PIPELINES.len() + icon_count() + INKS.len() * LETTERS.len()
}

fn icon_at(index: usize) -> Option<(Icon, f32)> {
    if let Some(&item) = Icon::ALL.get(index) {
        Some((item, 16.0))
    } else {
        SMALL_ICONS.get(index - Icon::ALL.len()).copied()
    }
}

fn warm_slice(from: usize, font_family: &SharedString, window: &mut Window, cx: &App) -> usize {
    let started = cx.background_executor().now();
    let mut next = from;
    while next < whole_list() && (cx.background_executor().now() - started) < EACH {
        let at = next - PIPELINES.len();
        if let Some((item, sz)) = icon_at(at) {
            let bounds = Bounds::new(Point::default(), size(px(sz), px(sz)));
            let path = SharedString::new_static(item.asset_path());
            let _ = window.paint_svg(
                bounds,
                path,
                None,
                TransformationMatrix::unit(),
                black(),
                cx,
            );
        } else {
            let glyph_idx = at - icon_count();
            warm_letters(
                INKS[glyph_idx / LETTERS.len()],
                LETTERS[glyph_idx % LETTERS.len()],
                font_family,
                window,
            );
        }
        next += 1;
    }
    next
}

fn warm_letters(
    (font_size, weight, color_fn, mono): Ink,
    chars: &'static str,
    font_family: &SharedString,
    window: &mut Window,
) {
    let color = color_fn(theme());
    let mut run = window.text_style().to_run(chars.len());
    run.font.family = if mono {
        SharedString::new_static(MONO_FONT)
    } else {
        font_family.clone()
    };
    run.font.weight = weight;
    run.color = color;
    let line = window
        .text_system()
        .layout_line(chars, px(font_size), &[run], None);
    let quarter = 0.25 / window.scale_factor();
    for run in &line.runs {
        for glyph in run.glyphs.iter().filter(|glyph| !glyph.is_emoji) {
            for step in 0..4 {
                let at = point(px(quarter * step as f32), px(0.0));
                let _ = window.paint_glyph(at, run.font_id, glyph.id, px(font_size), color);
            }
        }
    }
}

/// Mounts the idle GPU pre-warmer on the window root. Takes zero layout space and paints nothing.
pub fn ready(font: SharedString, window: &mut Window, cx: &mut App) -> impl IntoElement {
    let entity = window.use_keyed_state("ui-ready", cx, |_, _| Ready {
        font: font.clone(),
        ..Ready::default()
    });
    if entity.read(cx).font != font {
        entity.update(cx, |ready, _| ready.font = font);
    }
    entity
}

#[cfg(test)]
mod tests {
    use super::{INKS, LETTERS, PIPELINES, icon_at, icon_count, whole_list};

    /// Risk: the idle pre-warmer list goes out of sync with `Icon::ALL` or the type scale,
    /// indexing out of bounds or skipping icons during warm-up.
    #[test]
    fn warm_list_covers_pipelines_icons_and_type_scale() {
        assert_eq!(
            whole_list(),
            PIPELINES.len() + icon_count() + INKS.len() * LETTERS.len()
        );
        for i in 0..icon_count() {
            let (item, sz) = icon_at(i).expect("icon entry");
            assert!(sz >= 12.0 && item.asset_path().starts_with("icons/"));
        }
        assert!(icon_at(icon_count()).is_none());
    }
}
