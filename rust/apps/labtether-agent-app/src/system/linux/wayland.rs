//! What the compositor of this session can do.

use std::sync::OnceLock;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{Event, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

const LAYERS: &str = "zwlr_layer_shell_v1";
/// The first version in which a layer can have the keyboard like a window.
const LAYERS_VERSION: u32 = 4;

struct Names;

impl Dispatch<WlRegistry, GlobalListContents> for Names {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Whether windows can lie above the others in a corner of the screen. KDE, sway, Hyprland,
/// labwc and COSMIC can; GNOME cannot.
pub fn has_layers() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| {
        let asked = || {
            let connection = Connection::connect_to_env().ok()?;
            let (globals, _queue) = registry_queue_init::<Names>(&connection).ok()?;
            Some(globals.contents().with_list(|all| {
                all.iter()
                    .any(|it| it.interface == LAYERS && it.version >= LAYERS_VERSION)
            }))
        };
        asked().unwrap_or(false)
    })
}
