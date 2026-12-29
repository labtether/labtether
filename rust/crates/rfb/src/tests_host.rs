//! LabTether's own screen server and its viewer, joined.

use crate::*;

const RED: [u8; 4] = [0, 0, 255, 0];
const PINK: [u8; 4] = [200, 180, 255, 0];

/// A viewer and the device it is connected to, on a screen with two monitors.
struct Pair {
    client: Client,
    gate: Gate,
    host: Host,
    painter: Painter,
    canvas: Canvas,
    screens: Vec<Rect>,
}

const fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

impl Pair {
    fn open(mode: Mode) -> (Self, Vec<Wish>) {
        let size = (300, 200);
        let mut pair = Self {
            client: Client::new(mode, None),
            gate: Gate::new(mode),
            host: Host::new(mode, size, "nas01"),
            painter: Painter::new(size),
            canvas: Canvas::new(size.0, size.1),
            screens: vec![rect(0, 0, 200, 200), rect(200, 0, 100, 200)],
        };
        assert_eq!(pair.client.receive(GREETING), Ok(vec![Event::Greeted]));
        let mut wishes = Vec::new();
        for _ in 0..4 {
            wishes.extend(pair.talk());
        }
        (pair, wishes)
    }

    /// Passes on what waits on both sides.
    fn talk(&mut self) -> Vec<Wish> {
        let sent = self.client.take_output();
        let sent = self.gate.pass(&sent).expect("the Hub lets it pass");
        let wishes = self.host.receive(&sent).expect("known to the device");
        self.client
            .receive(&self.host.take_output())
            .expect("known to the viewer");
        wishes
    }

    fn paint(&mut self, wish: &Wish, pointer: PointerKind) -> Vec<Event> {
        let Wish::Picture { area, takes, .. } = wish else {
            panic!("{wish:?}");
        };
        let update = self
            .painter
            .update(&mut self.canvas, *area, &self.screens, pointer, *takes);
        let Some(update) = update else {
            return Vec::new();
        };
        self.client.receive(&update).expect("a picture")
    }

    fn fill(&mut self, area: Rect, colour: impl Fn(u32, u32) -> [u8; 4]) {
        let pixels = (0..area.height).flat_map(|y| (0..area.width).map(move |x| (x, y)));
        let pixels: Vec<u8> = pixels.flat_map(|(x, y)| colour(x, y)).collect();
        self.canvas.put(area, &pixels, area.width as usize * 4);
    }

    /// Whether the viewer sees what is on the device.
    fn is_equal(&self) -> bool {
        let whole = self.canvas.whole();
        let mut on_device = Vec::new();
        self.canvas.read(whole, &mut on_device);
        let on_viewer = self.client.screen().pixels().as_chunks::<4>().0;
        let on_viewer = on_viewer
            .iter()
            .map(|[b, g, r, _]| u32::from_le_bytes([*b, *g, *r, 0]));
        on_device.into_iter().eq(on_viewer)
    }
}

/// Risk: the picture is garbage for some contents: one colour, text, stripes, a photo, or a
/// block at the edge of the screen.
#[test]
fn the_viewer_sees_what_is_on_the_device() {
    let (mut pair, wishes) = Pair::open(Mode::Control);
    let noise = |x: u32, y: u32| (x * 7919 + y * 104_729).wrapping_mul(2_654_435_761);
    let contents: [&dyn Fn(u32, u32) -> [u8; 4]; 6] = [
        &|_, _| RED,
        &|x, y| if (x * y) % 7 == 0 { RED } else { PINK },
        &|x, _| [(x % 5) as u8, 0, 9, 0],
        &|_, y| [(y % 11) as u8, 50, 9, 0],
        &|x, y| [(x / 40) as u8, (y / 3) as u8, 7, 0],
        &|x, y| noise(x, y).to_le_bytes(),
    ];
    let whole = pair.canvas.whole();
    for content in contents {
        pair.fill(whole, content);
        let events = pair.paint(&wishes[0], PointerKind::Arrow);
        assert!(events.contains(&Event::Updated));
        assert!(pair.is_equal());
    }
    pair.fill(rect(299, 199, 1, 1), |_, _| RED);
    pair.paint(&wishes[0], PointerKind::Arrow);
    assert!(pair.is_equal());
}

/// Risk: a still screen sends pictures all the time, or a change on the other monitor is lost.
#[test]
fn only_changes_in_view_are_sent() {
    let (mut pair, wishes) = Pair::open(Mode::Control);
    let events = pair.paint(&wishes[0], PointerKind::Text);
    let screens = pair.screens.clone();
    let expected = [
        Event::Pointer(PointerKind::Text),
        Event::Screens(screens.clone()),
        Event::Updated,
    ];
    assert_eq!(events, expected);
    assert_eq!(pair.paint(&wishes[0], PointerKind::Text), []);
    let same = pair.canvas.whole();
    pair.fill(same, |_, _| [0; 4]);
    assert_eq!(pair.paint(&wishes[0], PointerKind::Text), []);

    pair.client.look_at(Some(screens[1]));
    let left = pair.talk().remove(0);
    let Wish::Picture { area, .. } = left else {
        panic!("{left:?}");
    };
    assert_eq!(area, screens[1]);
    pair.fill(rect(0, 0, 10, 10), |_, _| RED);
    assert_eq!(pair.paint(&left, PointerKind::Text), []);
    assert!(!pair.is_equal());
    pair.client.look_at(None);
    let all = pair.talk().remove(0);
    pair.paint(&all, PointerKind::Text);
    assert!(pair.is_equal());
}

/// Risk: after a monitor is plugged in, the viewer draws on the old size or stays black.
#[test]
fn a_new_size_is_asked_for_and_drawn() {
    let (mut pair, wishes) = Pair::open(Mode::Control);
    pair.paint(&wishes[0], PointerKind::Arrow);
    pair.canvas = Canvas::new(640, 100);
    pair.screens = vec![pair.canvas.whole()];
    let whole = pair.canvas.whole();
    pair.fill(whole, |_, _| PINK);
    let events = pair.paint(&wishes[0], PointerKind::Arrow);
    let screens = Event::Screens(vec![whole]);
    assert_eq!(events, [Event::Resized, screens, Event::Updated]);
    let next = pair.talk().remove(0);
    pair.canvas.mark_changed(whole);
    pair.paint(&next, PointerKind::Arrow);
    assert!(pair.is_equal());
}

/// Risk: text with letters outside of Latin-1 arrives broken, or keys of a person who may only
/// watch reach the device although the Hub let them pass.
#[test]
fn text_and_keys_arrive_as_far_as_they_may() {
    let words = "Größe 12 €, привет";
    let press = KeyPress {
        keysym: 0x61,
        down: true,
    };
    let (mut pair, wishes) = Pair::open(Mode::Control);
    let too_early = pair.client.send_clipboard(words);
    assert_eq!(too_early, Err(TextProblem::Letters));
    pair.paint(&wishes[0], PointerKind::Arrow);
    pair.client.send_clipboard(words).expect("any text");
    pair.client.press(press);
    let expected = [Wish::Clipboard(words.to_owned()), Wish::Press(press)];
    assert_eq!(pair.talk(), expected);
    let Wish::Picture { takes, .. } = wishes[0] else {
        panic!("{wishes:?}");
    };
    let copied = copied_text(words, takes).expect("short enough");
    let events = pair.client.receive(&copied).expect("text");
    assert_eq!(events, [Event::Clipboard(words.to_owned())]);

    let mut host = Host::new(Mode::ViewOnly, (9, 9), "nas01");
    let typed = [VERSION_3_8.as_slice(), &[1, 1, 4, 1, 0, 0, 0, 0, 0, 0x61]].concat();
    assert_eq!(host.receive(&typed), Ok(Vec::new()));
}

/// Risk: a person who only watches does not see the pointer of the device, or it leaves a
/// trail behind it.
#[test]
fn the_pointer_is_in_the_picture_of_a_person_who_watches() {
    let (mut pair, wishes) = Pair::open(Mode::ViewOnly);
    let Wish::Picture { takes, .. } = wishes[0] else {
        panic!("{wishes:?}");
    };
    assert!(takes.needs_pointer());
    let pointer = |x| Overlay {
        x,
        y: 198,
        width: 2,
        height: 4,
        pixels: [[0_u8, 0, 255, 255], [0; 4]].repeat(4).concat(),
    };
    for x in [-1, 63, 299] {
        pair.canvas.set_overlay(Some(pointer(x)));
        pair.paint(&wishes[0], PointerKind::Arrow);
        assert!(pair.is_equal(), "{x}");
    }
    let mut row = Vec::new();
    pair.canvas.read(rect(298, 199, 2, 1), &mut row);
    assert_eq!(row, [0, 0x00ff_0000]);
}

/// Risk: with LabTether's own screen server, every recording stops at its first picture.
#[test]
fn a_recording_shows_what_the_viewer_saw() {
    let (mut pair, wishes) = Pair::open(Mode::Control);
    let Wish::Picture { area, takes, .. } = &wishes[0] else {
        panic!("{wishes:?}");
    };
    pair.fill(pair.canvas.whole(), |x, y| [(x / 40) as u8, y as u8, 7, 0]);
    let (canvas, screens) = (&mut pair.canvas, &pair.screens);
    let update = pair
        .painter
        .update(canvas, *area, screens, PointerKind::Text, *takes)
        .expect("a picture");
    let size_and_format = [&[1, 44, 0, 200][..], &[0; 16]].concat();
    let description = [&size_and_format[..], &[0, 0, 0, 5], b"nas01"].concat();

    let mut picture = PictureOnly::default();
    let mut kept = picture.pass(&description).expect("a description");
    kept.extend(picture.pass(&update).expect("a picture"));
    let mut replay = Client::replay();
    replay.receive(&kept).expect("a replay");
    pair.client.receive(&update).expect("a picture");
    assert!(pair.is_equal());
    assert_eq!(replay.screen().pixels(), pair.client.screen().pixels());
}

/// Risk: flipping the unused alpha/padding byte in BGRx/BGRA captures causes full-screen false
/// dirty updates, or `put_dirty` corrupts untouched blocks / panics on out-of-bounds rects.
#[test]
fn alpha_only_changes_are_ignored_and_put_dirty_updates_only_dirty_rects() {
    let mut canvas = Canvas::new(160, 128);
    let whole = canvas.whole();
    let stride = 160 * 4;
    let mut frame = vec![0_u8; 128 * stride];
    for px in frame.as_chunks_mut::<4>().0 {
        *px = [10, 20, 30, 0x00];
    }
    canvas.put(whole, &frame, stride);
    assert!(!canvas.take_changed(whole).is_empty());
    assert!(!canvas.is_changed(whole));

    // Flipping only the 4th (unused/alpha) byte across the whole screen must mark nothing changed.
    for px in frame.as_chunks_mut::<4>().0 {
        px[3] = 0xff;
    }
    canvas.put(whole, &frame, stride);
    assert!(
        !canvas.is_changed(whole),
        "unused 4th byte must not trigger dirty blocks"
    );

    // Mutate two pixels: one inside the dirty rect (block 0,0) and one outside (block 2,1).
    frame[4..8].copy_from_slice(&[99, 88, 77, 0xaa]);
    let outside = (70 * stride) + (130 * 4);
    frame[outside..outside + 4].copy_from_slice(&[1, 2, 3, 0xff]);
    canvas.put_dirty(
        whole,
        &frame,
        stride,
        &[rect(0, 0, 8, 8), rect(500, 500, 32, 32)],
    );
    let changed = canvas.take_changed(whole);
    assert_eq!(changed, vec![rect(0, 0, 64, 64)]);

    let mut out = Vec::new();
    canvas.read(rect(1, 0, 1, 1), &mut out);
    assert_eq!(out, vec![u32::from_le_bytes([99, 88, 77, 0])]);
    canvas.read(rect(130, 70, 1, 1), &mut out);
    assert_eq!(out, vec![u32::from_le_bytes([10, 20, 30, 0])]);
}
