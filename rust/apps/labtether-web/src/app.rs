//! Gets the fonts and opens the app over the whole page.

use std::borrow::Cow;

use gpui::{App, AppContext, WindowOptions};
use js_sys::{ArrayBuffer, Uint8Array};
use labtether_ui_desktop::DesktopShell;
use labtether_ui_desktop::keybindings::register_keybindings;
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
        match fonts().await {
            Ok(fonts) => gpui_platform::single_threaded_web().run(|cx| open(fonts, cx)),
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
}

/// The fonts that `index.html` names. The browser has begun to load them already.
async fn fonts() -> Result<Vec<Cow<'static, [u8]>>, JsValue> {
    let window = web_sys::window().ok_or(JsValue::NULL)?;
    let document = window.document().ok_or(JsValue::NULL)?;
    let links = document.get_elements_by_class_name("font");
    let mut fonts = Vec::new();
    for link in (0..links.length()).filter_map(|index| links.item(index)) {
        let link: HtmlLinkElement = link.unchecked_into();
        let answer: Response = JsFuture::from(window.fetch_with_str(&link.href()))
            .await?
            .unchecked_into();
        if !answer.ok() {
            return Err(JsValue::NULL);
        }
        let content: ArrayBuffer = JsFuture::from(answer.array_buffer()?)
            .await?
            .unchecked_into();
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
