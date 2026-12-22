//! A screen server made of bytes, as RFC 6143 describes it.

use flate2::{Compress, Compression, FlushCompress};

use crate::*;

const HELLO: &[u8] = b"RFB 003.008\n";
const CONTROL: u32 = 0xffe3;
const ALT: u32 = 0xffe9;
const SHIFT: u32 = 0xffe1;

/// The size and format of a screen named "nas01".
fn description(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend(width.to_be_bytes());
    bytes.extend(height.to_be_bytes());
    bytes.extend([0; 16]);
    bytes.extend(5_u32.to_be_bytes());
    bytes.extend(b"nas01");
    bytes
}

/// A client that is signed in without a password.
fn open(mode: Mode, width: u16, height: u16) -> Client {
    let mut client = Client::new(mode, None);
    assert_eq!(client.receive(HELLO), Ok(vec![Event::Greeted]));
    client.receive(&[1, 1]).expect("sign-ins");
    client.receive(&[0; 4]).expect("signed in");
    let events = client.receive(&description(width, height)).expect("size");
    let name = "nas01".to_owned();
    assert_eq!(events, [Event::Ready { name }]);
    client.screen_mut().take_changed();
    client
}

fn part(x: u16, y: u16, width: u16, height: u16, encoding: i32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for number in [x, y, width, height] {
        bytes.extend(number.to_be_bytes());
    }
    bytes.extend(encoding.to_be_bytes());
    bytes
}

fn update(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = vec![0, 0];
    bytes.extend((parts.len() as u16).to_be_bytes());
    bytes.extend(parts.concat());
    bytes
}

fn zrle(zlib: &mut Compress, mut head: Vec<u8>, tiles: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(tiles.len() + 1024);
    zlib.compress_vec(tiles, &mut data, FlushCompress::Sync)
        .expect("compress");
    head.extend((data.len() as u32).to_be_bytes());
    head.extend(data);
    head
}

fn pixel(client: &mut Client, x: u32, y: u32) -> [u8; 4] {
    // Marks nothing and reads through what the app reads: the tiles.
    let whole = client.screen().whole();
    client.screen_mut().copy(0, 0, whole);
    let tiles = client.screen_mut().take_changed();
    let tile = tiles
        .iter()
        .find(|tile| {
            (tile.area.x..tile.area.x + tile.area.width).contains(&x)
                && (tile.area.y..tile.area.y + tile.area.height).contains(&y)
        })
        .expect("tile");
    let at = ((y - tile.outer.y) * tile.outer.width + x - tile.outer.x) as usize * 4;
    tile.pixels[at..at + 4].try_into().expect("pixel")
}

/// Risk: the picture is garbage, because one of the ways to send a tile is read wrongly or the
/// compression starts again with each update.
#[test]
fn every_kind_of_tile_is_drawn() {
    let mut client = open(Mode::Control, 100, 70);
    let mut zlib = Compress::new(Compression::fast(), true);
    let (red, blue, green) = ([0, 0, 255_u8], [255, 0, 0_u8], [0, 255, 0_u8]);

    // 100 by 70 is four tiles: 64x64, 36x64, 64x6 and 36x6.
    let mut tiles = vec![1];
    tiles.extend(red);
    // Two colours, one bit for each pixel: blue, but the first pixel of each row is green.
    tiles.push(2);
    tiles.extend(blue);
    tiles.extend(green);
    for _ in 0..64 {
        tiles.extend([0b1000_0000, 0, 0, 0, 0]);
    }
    // Runs: 300 green pixels, and red to the end.
    tiles.push(128);
    tiles.extend(green);
    tiles.extend([255, 44]);
    tiles.extend(red);
    tiles.push(84 - 1);
    // Runs with a palette of three: one red, two blue, and green to the end.
    tiles.push(131);
    tiles.extend([red, blue, green].concat());
    tiles.extend([0, 0x81, 1, 0x82, 213 - 1]);
    let first = zrle(&mut zlib, part(0, 0, 100, 70, 16), &tiles);
    let events = client.receive(&update(&[first])).expect("update");
    assert_eq!(events, [Event::Updated]);
    for (x, y, colour) in [
        (0, 0, red),
        (63, 63, red),
        (64, 0, green),
        (65, 0, blue),
        (64, 63, green),
        (99, 63, blue),
        (0, 64, green),
        (43, 68, green),
        (44, 68, red),
        (64, 64, red),
        (65, 64, blue),
        (66, 64, blue),
        (67, 64, green),
        (99, 69, green),
    ] {
        let [b, g, r] = colour;
        assert_eq!(pixel(&mut client, x, y), [b, g, r, 255], "{x},{y}");
    }

    // The same stream goes on, now with three colours of two bits each and plain pixels.
    let mut tiles = vec![3];
    tiles.extend([red, blue, green].concat());
    tiles.extend([0b0001_1000, 0b0001_1000]);
    let small = zrle(&mut zlib, part(10, 10, 4, 2, 16), &tiles);
    let mut plain = vec![0];
    plain.extend([green, blue].concat());
    let plain = zrle(&mut zlib, part(20, 20, 2, 1, 16), &plain);
    client.receive(&update(&[small, plain])).expect("update");
    let shown = [10, 11, 12, 13].map(|x| pixel(&mut client, x, 11));
    assert_eq!(
        shown,
        [
            [0, 0, 255, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255]
        ]
    );
    assert_eq!(pixel(&mut client, 21, 20), [255, 0, 0, 255]);
}

/// Risk: bytes arrive in any size, and a message that is cut in two breaks the picture or ends
/// the connection.
#[test]
fn an_update_may_arrive_byte_by_byte() {
    let mut client = open(Mode::Control, 4, 4);
    let mut raw = part(0, 0, 2, 2, 0);
    raw.extend([10, 20, 30, 0].repeat(4));
    let mut copy = part(1, 1, 2, 2, 1);
    copy.extend([0, 0, 0, 0]);
    let mut pointer = part(0, 0, 9, 1, -239);
    pointer.extend([7; 9 * 4 + 2]);
    let mut all = update(&[raw, copy, pointer]);
    all.extend([3, 0, 0, 0, 0, 0, 0, 2, b'o', 0xe9]);
    all.push(2);
    let mut events = Vec::new();
    for byte in all {
        events.extend(client.receive(&[byte]).expect("byte"));
    }
    assert_eq!(events, [Event::Updated, Event::Clipboard("oé".to_owned())]);
    assert_eq!(pixel(&mut client, 2, 2), [10, 20, 30, 255]);
    assert_eq!(pixel(&mut client, 3, 3), [0, 0, 0, 255]);
}

/// Risk: a screen server that is broken or hostile makes the app stop or use all memory.
#[test]
fn nonsense_from_the_server_ends_the_connection() {
    let mut outside = part(3, 3, 2, 2, 0);
    outside.extend([0; 16]);
    let mut copy = part(0, 0, 2, 2, 1);
    copy.extend([0, 3, 0, 3]);
    let mut huge = part(0, 0, 4, 4, 16);
    huge.extend(u32::MAX.to_be_bytes());
    let mut not_zlib = part(0, 0, 4, 4, 16);
    not_zlib.extend([0, 0, 0, 4, 1, 2, 3, 4]);
    let mut zlib = Compress::new(Compression::fast(), true);
    let too_long = zrle(&mut zlib, part(0, 0, 4, 4, 16), &[128, 1, 2, 3, 200]);
    let mut zlib = Compress::new(Compression::fast(), true);
    let cut_off = zrle(&mut zlib, part(0, 0, 4, 4, 16), &[0, 1, 2]);
    let mut zlib = Compress::new(Compression::fast(), true);
    let bomb = zrle(&mut zlib, part(0, 0, 4, 4, 16), &vec![0; 4_000_000]);
    for bad in [outside, copy, huge, not_zlib, too_long, cut_off, bomb] {
        let mut client = open(Mode::Control, 4, 4);
        assert_eq!(client.receive(&update(&[bad])), Err(RfbError::BadData));
    }
    let mut client = open(Mode::Control, 4, 4);
    let grown = update(&[part(0, 0, 65_535, 65_535, -223)]);
    assert_eq!(client.receive(&grown), Err(RfbError::ScreenTooLarge));
}

/// Risk: after a change of size the app draws on the old screen, or never asks for the new one.
#[test]
fn a_new_size_gives_a_new_screen() {
    let mut client = open(Mode::Control, 300, 200);
    client.take_output();
    let events = client.receive(&update(&[part(0, 0, 600, 300, -223)]));
    assert_eq!(events.expect("size"), [Event::Resized, Event::Updated]);
    assert_eq!(
        (client.screen().width(), client.screen().height()),
        (600, 300)
    );
    assert_eq!(client.screen_mut().take_changed().len(), 6);
    assert_eq!(client.take_output(), [3, 0, 0, 0, 0, 0, 2, 88, 1, 44]);
}

/// Risk: a small change uploads the whole screen, or leaves the tile next to it out of date.
#[test]
fn only_tiles_that_changed_are_drawn_again() {
    let mut client = open(Mode::Control, 1024, 768);
    let mut dot = |x, y| {
        let mut raw = part(x, y, 1, 1, 0);
        raw.extend([1, 2, 3, 0]);
        client.receive(&update(&[raw])).expect("dot");
        let tiles = client.screen_mut().take_changed();
        tiles.iter().map(|tile| tile.index).collect::<Vec<_>>()
    };
    assert_eq!(dot(100, 100), [0]);
    assert_eq!(dot(256, 300), [4, 5]);
    assert_eq!(dot(1023, 767), [11]);
}

/// Risk: a person hears "wrong password" when none was asked for, or the other way round.
#[test]
fn a_failed_sign_in_says_why() {
    let try_with = |password: &str, answers: &[&[u8]]| {
        let mut client = Client::new(Mode::Control, Some(password.to_owned()));
        let answers = answers.iter().map(|bytes| client.receive(bytes));
        answers.last().expect("answer").expect_err("refused")
    };
    let challenge = [7; 16];
    let refused = [0, 0, 0, 1];
    assert_eq!(
        try_with("wrong", &[HELLO, &[1, 2], &challenge, &refused]),
        RfbError::WrongPassword
    );
    assert_eq!(try_with("", &[HELLO, &[1, 2]]), RfbError::PasswordNeeded);
    assert_eq!(try_with("", &[HELLO, &[1, 19]]), RfbError::UnknownSignIn);
    assert_eq!(try_with("", &[b"SSH-2.0-Open"]), RfbError::NotRfb);
    assert_eq!(try_with("", &[b"RFB 003.003\n"]), RfbError::TooOld);
    let mut reason = vec![0, 0, 0, 0, 8];
    reason.extend(b"too\nmany");
    assert_eq!(
        try_with("", &[HELLO, &reason]),
        RfbError::Refused("toomany".to_owned())
    );
}

/// Everything a client sends from the first byte on, with input in it.
fn everything_sent() -> Vec<u8> {
    let mut client = open(Mode::Control, 640, 480);
    client.press(KeyPress {
        keysym: 0x61,
        down: true,
    });
    client.point(1, 10, 9_999);
    client.send_clipboard("text").expect("Latin-1");
    client.ask_for_changes();
    client.take_output()
}

/// Risk: a person who may only watch types and clicks with an app of their own.
#[test]
fn the_gate_keeps_input_of_a_viewer_away_from_the_device() {
    let sent = everything_sent();
    let with_input = Gate::new(Mode::Control).pass(&sent).expect("known");
    assert_eq!(with_input, sent, "a person in control reaches the device");
    assert!(
        sent.windows(8)
            .any(|part| part == [4, 1, 0, 0, 0, 0, 0, 0x61])
    );
    assert!(sent.windows(6).any(|part| part == [5, 1, 0, 10, 1, 223]));

    let mut gate = Gate::new(Mode::ViewOnly);
    let mut passed = Vec::new();
    for byte in &sent {
        passed.extend(gate.pass(&[*byte]).expect("known"));
    }
    assert!(gate.signed_in());
    let input = 8 + 6 + 8 + 4;
    let ask = 10;
    let before_input = sent.len() - input - ask;
    let expected = [&sent[..before_input], &sent[sent.len() - ask..]].concat();
    assert_eq!(passed, expected);
}

/// Risk: the Hub is used as a tunnel for something else, or for messages it cannot check.
#[test]
fn the_gate_passes_nothing_but_vnc() {
    let hello = VERSION_3_8.as_slice();
    let bad: [&[&[u8]]; 6] = [
        &[b"GET / HTTP/1"],
        &[b"RFB 003.003\n"],
        // TLS and other sign-ins, which would hide the rest from the Hub.
        &[hello, &[19]],
        &[hello, &[1, 1], &[251, 0, 0, 0]],
        &[hello, &[1, 1], &[2, 0, 255, 255]],
        &[hello, &[1, 1], &[6, 0, 0, 0, 255, 0, 0, 0]],
    ];
    for parts in bad {
        let answer = Gate::new(Mode::Control).pass(&parts.concat());
        assert_eq!(answer, Err(GateError), "{parts:?}");
    }
    // An app that asks to be alone does not put anybody else out.
    let alone = [hello, &[1, 0]].concat();
    let shared = [hello, &[1, 1]].concat();
    assert_eq!(Gate::new(Mode::ViewOnly).pass(&alone), Ok(shared));
}

const fn key(keysym: u32, down: bool) -> KeyPress {
    KeyPress { keysym, down }
}

/// Risk: Ctrl+C types a "c", "@" on a German keyboard becomes a shortcut, or a capital letter
/// arrives small.
#[test]
fn keys_arrive_as_they_were_meant() {
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    let down = |held: Modifiers, name: &str, typed: Option<&str>| {
        let mut keyboard = Keyboard::default();
        keyboard.hold(held);
        keyboard.press(name, typed)
    };
    assert_eq!(
        down(Modifiers::default(), "a", Some("a")),
        [key(0x61, true)]
    );
    assert_eq!(down(shift, "a", Some("A")), [key(0x41, true)]);
    assert_eq!(down(control, "c", None), [key(0x63, true)]);
    assert_eq!(down(alt, "f4", None), [key(0xffc1, true)]);
    assert_eq!(down(alt, "f", Some("ƒ")), [key(0x66, true)]);
    assert_eq!(
        down(Modifiers::default(), "€", Some("€")),
        [key(0x0100_20ac, true)]
    );
    assert_eq!(
        down(Modifiers::default(), "enter", Some("\r")),
        [key(0xff0d, true)]
    );
    assert_eq!(
        down(alt, "l", Some("@")),
        [
            key(ALT, false),
            key(0x40, true),
            key(0x40, false),
            key(ALT, true)
        ]
    );
}

/// Risk: a key stays down on the device after it went up here, and repeats for ever.
#[test]
fn no_key_stays_down() {
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    let mut keyboard = Keyboard::default();
    assert_eq!(keyboard.hold(shift), [key(SHIFT, true)]);
    assert_eq!(keyboard.press("!", Some("!")), [key(0x21, true)]);
    assert_eq!(keyboard.hold(Modifiers::default()), [key(SHIFT, false)]);
    assert_eq!(keyboard.release("1"), [key(0x21, false)]);
    assert_eq!(keyboard.release("1"), []);

    keyboard.hold(shift);
    keyboard.press("a", Some("A"));
    assert_eq!(
        keyboard.release_all(),
        [key(0x41, false), key(SHIFT, false)]
    );

    let presses = keyboard.ctrl_alt_del();
    let ends_up = |keysym| presses.iter().rfind(|press| press.keysym == keysym);
    for keysym in [CONTROL, ALT, 0xffff] {
        assert_eq!(ends_up(keysym), Some(&key(keysym, false)));
    }
}

/// Risk: GPUI leaves out the release when a letter is typed twice within 20 ms, as a password
/// manager does, and the device misses the second letter.
#[test]
fn a_letter_typed_twice_arrives_twice() {
    let mut keyboard = Keyboard::default();
    assert_eq!(keyboard.press("e", Some("e")), [key(0x65, true)]);
    assert_eq!(
        keyboard.press("e", Some("E")),
        [key(0x65, false), key(0x45, true)]
    );
    assert_eq!(keyboard.release("e"), [key(0x45, false)]);
}

/// Risk: a recording holds a password that somebody copied on the device, or shows another
/// picture than the person saw.
#[test]
fn a_recording_has_the_picture_and_not_the_clipboard() {
    let mut zlib = Compress::new(Compression::fast(), true);
    let (red, blue) = ([0, 0, 255_u8], [255, 0, 0_u8]);
    let mut raw = part(0, 0, 2, 1, 0);
    raw.extend([0, 255, 0, 0, 0, 255, 0, 0]);
    let first = zrle(&mut zlib, part(0, 0, 8, 8, 16), &[&[1][..], &red].concat());
    let second = zrle(&mut zlib, part(4, 0, 4, 8, 16), &[&[1][..], &blue].concat());
    let clipboard = [&[3, 0, 0, 0, 0, 0, 0, 7][..], b"hunter2"].concat();
    let sent = [
        description(8, 8),
        update(&[first, raw]),
        clipboard,
        vec![2],
        update(&[second]),
    ]
    .concat();
    // The network cuts messages anywhere.
    let mut picture = PictureOnly::default();
    let kept: Vec<u8> = sent
        .chunks(5)
        .flat_map(|bytes| picture.pass(bytes).expect("picture"))
        .collect();
    assert_eq!(kept.len(), sent.len() - 16);
    assert!(!kept.windows(7).any(|bytes| bytes == b"hunter2"));

    let mut shown = Client::replay();
    shown.receive(&kept).expect("replay");
    for (x, colour) in [(0, [0, 255, 0]), (3, red), (4, blue)] {
        let [b, g, r] = colour;
        assert_eq!(pixel(&mut shown, x, 0), [b, g, r, 255]);
    }
}
