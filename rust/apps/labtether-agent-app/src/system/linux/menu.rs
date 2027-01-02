//! The menu of the icon, as `com.canonical.dbusmenu`. GNOME shows nothing else on a click, so
//! the panel is its first entry.

use std::collections::HashMap;

use serde::Serialize;
use tokio::sync::mpsc::UnboundedSender;
use zbus::fdo::{Error, Result};
use zbus::{OwnedVariant, Structure, Type, Variant};

use super::super::TrayEvent;
use super::x11;

pub const PATH: &str = "/MenuBar";
/// The entries never change, so neither does their number.
const REVISION: u32 = 1;
const ROOT: i32 = 0;

#[derive(Clone, Copy)]
enum Entry {
    Act(&'static str, TrayEvent),
    Line,
}

/// An entry's number is its place here, from 1.
const ENTRIES: [Entry; 5] = [
    Entry::Act("Show", TrayEvent::Panel(None)),
    Entry::Act("Open Hub", TrayEvent::OpenHub),
    Entry::Act("Settings", TrayEvent::Settings),
    Entry::Line,
    Entry::Act("Quit", TrayEvent::Quit),
];

type Properties = HashMap<&'static str, Variant<'static>>;

#[derive(Serialize, Type)]
struct Layout {
    id: i32,
    properties: Properties,
    children: Vec<Variant<'static>>,
}

fn entry(id: i32) -> Option<Entry> {
    let place = usize::try_from(id).ok()?.checked_sub(1)?;
    ENTRIES.get(place).copied()
}

fn ids() -> impl Iterator<Item = i32> {
    (1..).take(ENTRIES.len())
}

fn properties(id: i32) -> Option<Properties> {
    if id == ROOT {
        return Some(HashMap::from([("children-display", "submenu".into())]));
    }
    Some(match entry(id)? {
        Entry::Act(label, _) => HashMap::from([("label", label.into())]),
        Entry::Line => HashMap::from([("type", "separator".into())]),
    })
}

fn child(id: i32) -> Option<Variant<'static>> {
    let children: Vec<Variant<'static>> = Vec::new();
    let fields = Structure::builder()
        .add_field(id)
        .add_field(properties(id)?)
        .add_field(children);
    fields.build().ok().map(Variant::from)
}

fn unknown() -> Error {
    Error::InvalidArgs("There is no such entry.".to_owned())
}

pub struct Menu {
    pub events: UnboundedSender<TrayEvent>,
}

impl Menu {
    fn act(&self, id: i32, what: &str) -> bool {
        let Some(entry) = entry(id) else {
            return id == ROOT;
        };
        if what == "clicked"
            && let Entry::Act(_, event) = entry
        {
            // The pointer is where the menu was, which is beside the icon.
            let event = match event {
                TrayEvent::Panel(_) => TrayEvent::Panel(x11::pointer()),
                other => other,
            };
            let _ = self.events.send(event);
        }
        true
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu", introspection_docs = false)]
impl Menu {
    #[zbus(out_args("revision", "layout"))]
    fn get_layout(&self, parent: i32, depth: i32, _names: Vec<String>) -> Result<(u32, Layout)> {
        let children = if parent == ROOT && depth != 0 {
            ids().filter_map(child).collect()
        } else {
            Vec::new()
        };
        let layout = Layout {
            id: parent,
            properties: properties(parent).ok_or_else(unknown)?,
            children,
        };
        Ok((REVISION, layout))
    }

    fn get_group_properties(
        &self,
        wanted: Vec<i32>,
        _names: Vec<String>,
    ) -> Vec<(i32, Properties)> {
        let wanted = if wanted.is_empty() {
            std::iter::once(ROOT).chain(ids()).collect()
        } else {
            wanted
        };
        wanted
            .into_iter()
            .filter_map(|id| Some((id, properties(id)?)))
            .collect()
    }

    fn get_property(&self, id: i32, name: &str) -> Result<Variant<'static>> {
        properties(id)
            .and_then(|mut all| all.remove(name))
            .ok_or_else(unknown)
    }

    fn event(&self, id: i32, what: &str, _data: OwnedVariant, _time: u32) -> Result<()> {
        if self.act(id, what) {
            Ok(())
        } else {
            Err(unknown())
        }
    }

    /// Returns the numbers that are not in the menu.
    fn event_group(&self, events: Vec<(i32, String, OwnedVariant, u32)>) -> Vec<i32> {
        events
            .into_iter()
            .filter(|(id, what, _, _)| !self.act(*id, what))
            .map(|(id, ..)| id)
            .collect()
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(out_args("updates_needed", "id_errors"))]
    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}
