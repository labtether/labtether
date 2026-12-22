//! A service: what runs on which device, and its address.

use labtether_client_core::record_edits::{RecordDraft, ServiceDraft};

use super::{Editor, Field, FieldSpec, FormError, Slot, Typed, changed, merge, spec};
use crate::{DesktopState, ServiceItem};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceForm {
    pub(super) saved: Option<Box<ServiceItem>>,
    pub host: Option<String>,
}

impl From<&ServiceItem> for ServiceForm {
    fn from(service: &ServiceItem) -> Self {
        Self {
            host: Some(service.host_id.clone()).filter(|id| !id.is_empty()),
            saved: Some(Box::new(service.clone())),
        }
    }
}

impl Editor for ServiceForm {
    fn noun(&self) -> &'static str {
        "service"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        vec![
            spec(Field::Name, "Name", "Grafana"),
            spec(Field::Address, "Address", "https://grafana.example.test"),
            spec(Field::Category, "Category", "Monitoring"),
        ]
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        vec![
            (Field::Name, saved.name.clone()),
            (Field::Address, saved.url.clone().unwrap_or_default()),
            (Field::Category, saved.category.clone()),
        ]
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let name = typed.name()?;
        let host = self.host.clone();
        let host =
            host.ok_or_else(|| FormError::at(Field::Chosen(Slot::Device), "Choose a device."))?;
        let saved_url = saved.map(|it| it.url.clone().unwrap_or_default());
        Ok(RecordDraft::Service(ServiceDraft {
            version: saved.map(|it| it.version.clone()),
            name: changed(name, saved.map(|it| &it.name)),
            category: changed(typed.text(Field::Category), saved.map(|it| &it.category)),
            host_asset_id: changed(host, saved.map(|it| &it.host_id)),
            url: changed(typed.text(Field::Address), saved_url.as_ref()),
        }))
    }

    fn catch_up(&mut self, state: &DesktopState, _typed: Typed) {
        let Some(saved) = &self.saved else {
            return;
        };
        let mut services = state.infra.services.iter();
        let Some(now) = services.find(|service| service.id == saved.id) else {
            return;
        };
        let (before, now) = (Self::from(&**saved), Self::from(now));
        merge(&mut self.host, before.host, now.host);
        self.saved = now.saved;
    }

    fn chosen(&self, slot: Slot) -> Vec<&str> {
        let host = self.host.as_deref().filter(|_| slot == Slot::Device);
        host.into_iter().collect()
    }

    fn pick(&mut self, _slot: Slot, id: &str) {
        self.host = Some(id.to_owned());
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        Some(match hub_field {
            "url" => Field::Address,
            "category" => Field::Category,
            "host_asset_id" => Field::Chosen(Slot::Device),
            _ => return None,
        })
    }
}
