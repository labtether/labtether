//! The icon, as `org.kde.StatusNotifierItem`.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::mpsc::UnboundedSender;
use zbus::ObjectPath;
use zbus::object_server::SignalEmitter;

use super::super::{Anchor, Look, TrayEvent};
use super::icon::{self, Picture};
use super::menu;

pub const PATH: &str = "/StatusNotifierItem";

/// What the icon says now. The bar asks for it when it likes.
#[derive(Clone)]
pub struct Shown {
    pub look: Look,
    pub words: String,
}

pub struct Item {
    pub shown: Arc<Mutex<Shown>>,
    pub events: UnboundedSender<TrayEvent>,
}

impl Item {
    fn now(&self) -> Shown {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn open_panel(&self, x: i32, y: i32) {
        // Bars that do not know the place of the click send zeros.
        let anchor = (x > 0 || y > 0).then_some(Anchor {
            x: x as f32,
            y: y as f32,
            width: 0.0,
            height: 0.0,
        });
        let _ = self.events.send(TrayEvent::Panel(anchor));
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem", introspection_docs = false)]
impl Item {
    fn activate(&self, x: i32, y: i32) {
        self.open_panel(x, y);
    }

    /// A click with the middle button.
    fn secondary_activate(&self, x: i32, y: i32) {
        self.open_panel(x, y);
    }

    /// For bars that cannot show the menu themselves.
    fn context_menu(&self, x: i32, y: i32) {
        self.open_panel(x, y);
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(property(emits_changed_signal = "const"))]
    fn category(&self) -> &str {
        "SystemServices"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn id(&self) -> &str {
        "labtether-agent"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn title(&self) -> &str {
        "LabTether Agent"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(menu::PATH)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn icon_theme_path(&self) -> &str {
        ""
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn icon_pixmap(&self) -> Vec<Picture> {
        icon::pictures(self.now().look)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn overlay_icon_pixmap(&self) -> Vec<Picture> {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn attention_icon_pixmap(&self) -> Vec<Picture> {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn attention_movie_name(&self) -> &str {
        ""
    }

    /// The name of an icon, its pictures, the words, and more words that we do not have.
    #[zbus(property(emits_changed_signal = "false"))]
    fn tool_tip(&self) -> (String, Vec<Picture>, String, String) {
        (String::new(), Vec::new(), self.now().words, String::new())
    }

    #[zbus(signal)]
    pub async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}
