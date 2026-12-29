//! Gets the UI fonts in parallel, opens the app immediately, and lazy-loads
//! monospace fonts in the background so first paint does not block on them.

use std::borrow::Cow;

use gpui::{App, AppContext, WindowOptions};
use js_sys::{Array, ArrayBuffer, Promise, Uint8Array};
use labtether_ui_desktop::keybindings::register_keybindings;
use labtether_ui_desktop::{DesktopShell, IconAssets};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{HtmlLinkElement, Response};

/// The Hub's own version, when a release sets it.
const VERSION: &str = match option_env!("LABTETHER_HUB_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

pub(crate) fn start() {
    gpui_platform::web_init();
    spawn_local(async {
        match fetch_fonts("font").await {
            Ok(fonts) => gpui_platform::single_threaded_web()
                .with_assets(IconAssets)
                .run(|cx| open(fonts, cx)),
            Err(_) => say("The Hub did not send all of LabTether. Reload the page."),
        }
    });
}

fn open(fonts: Vec<Cow<'static, [u8]>>, cx: &mut App) {
    if cx.text_system().add_fonts(fonts).is_err() {
        say("The Hub did not send all of LabTether. Reload the page.");
        return;
    }
    register_keybindings(cx);
    let opening = cx.open_window(WindowOptions::default(), |window, cx| {
        cx.new(|cx| DesktopShell::open_in_browser(VERSION, window, cx))
    });
    cx.spawn(async move |_| {
        if opening.await.is_err() {
            say("LabTether draws with WebGL 2 or WebGPU. This browser has neither turned on.");
        }
    })
    .detach();
    // Lazy-load JetBrains Mono in parallel after first paint so terminal/log views pick it up
    // without delaying startup.
    cx.spawn(async move |cx| {
        if let Ok(mono) = fetch_fonts("font-mono").await
            && !mono.is_empty()
        {
            cx.update(|cx| {
                if cx.text_system().add_fonts(mono).is_ok() {
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

/// Fetches every font link matching `class_name` concurrently via `Promise.all`.
async fn fetch_fonts(class_name: &str) -> Result<Vec<Cow<'static, [u8]>>, JsValue> {
    let window = web_sys::window().ok_or(JsValue::NULL)?;
    let document = window.document().ok_or(JsValue::NULL)?;
    let links = document.get_elements_by_class_name(class_name);
    let fetches = Array::new();
    for link in (0..links.length()).filter_map(|index| links.item(index)) {
        let link: HtmlLinkElement = link.unchecked_into();
        fetches.push(&window.fetch_with_str(&link.href()));
    }
    if fetches.length() == 0 {
        return Ok(Vec::new());
    }
    let responses: Array = JsFuture::from(Promise::all(&fetches))
        .await?
        .unchecked_into();
    let buffers = Array::new();
    for item in responses.iter() {
        let answer: Response = item.unchecked_into();
        if !answer.ok() {
            return Err(JsValue::NULL);
        }
        buffers.push(&answer.array_buffer()?.into());
    }
    let contents: Array = JsFuture::from(Promise::all(&buffers))
        .await?
        .unchecked_into();
    let mut fonts = Vec::with_capacity(contents.length() as usize);
    for item in contents.iter() {
        let content: ArrayBuffer = item.unchecked_into();
        fonts.push(Cow::Owned(Uint8Array::new(&content).to_vec()));
    }
    Ok(fonts)
}

/// Puts `words` where the page said that it is loading.
fn say(words: &str) {
    let document = web_sys::window().and_then(|window| window.document());
    if let Some(place) = document.and_then(|document| document.get_element_by_id("start")) {
        place.set_text_content(Some(words));
    }
}
