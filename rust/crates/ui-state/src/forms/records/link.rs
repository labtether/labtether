//! A link between two devices, read as "docker01 runs on pve01".

use labtether_client_core::record_edits::{LinkDraft, RecordDraft};

use super::{Editor, Field, FieldSpec, FormError, Slot, Typed};
use crate::{DesktopState, Relation, TopologyEdge};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkForm {
    pub(super) saved: Option<Box<TopologyEdge>>,
    pub source: Option<String>,
    pub relation: Relation,
    pub target: Option<String>,
}

impl LinkForm {
    /// A new link of a device.
    pub fn of(asset_id: impl Into<String>) -> Self {
        Self {
            saved: None,
            source: Some(asset_id.into()),
            relation: Relation::HostedOn,
            target: None,
        }
    }
}

impl From<&TopologyEdge> for LinkForm {
    fn from(edge: &TopologyEdge) -> Self {
        Self {
            source: Some(edge.source_id.clone()),
            relation: edge.relation,
            target: Some(edge.target_id.clone()),
            saved: Some(Box::new(edge.clone())),
        }
    }
}

impl Editor for LinkForm {
    fn noun(&self) -> &'static str {
        "link"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, "link"))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        Vec::new()
    }

    fn texts(&self) -> Vec<(Field, String)> {
        Vec::new()
    }

    fn draft(&self, _typed: Typed) -> Result<RecordDraft, FormError> {
        let device = |id: &Option<String>, slot| {
            let missing = || FormError::at(Field::Chosen(slot), "Choose a device.");
            id.clone().ok_or_else(missing)
        };
        let source = device(&self.source, Slot::Device)?;
        let target = device(&self.target, Slot::OtherDevice)?;
        if source == target {
            let why = "Choose two different devices.";
            return Err(FormError::at(Field::Chosen(Slot::OtherDevice), why));
        }
        Ok(RecordDraft::Link(LinkDraft {
            source_asset_id: source,
            target_asset_id: target,
            relationship_type: self.relation.slug().to_owned(),
        }))
    }

    /// A link that somebody else changed has another ID, so the Hub does not find this one.
    fn catch_up(&mut self, _state: &DesktopState, _typed: Typed) {}

    fn chosen(&self, slot: Slot) -> Vec<&str> {
        let end = match slot {
            Slot::Device => &self.source,
            Slot::OtherDevice => &self.target,
            _ => &None,
        };
        end.as_deref().into_iter().collect()
    }

    fn pick(&mut self, slot: Slot, id: &str) {
        match slot {
            Slot::Device => self.source = Some(id.to_owned()),
            Slot::OtherDevice => self.target = Some(id.to_owned()),
            _ => {}
        }
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        match hub_field {
            "source_asset_id" => Some(Field::Chosen(Slot::Device)),
            "target_asset_id" => Some(Field::Chosen(Slot::OtherDevice)),
            _ => None,
        }
    }
}
