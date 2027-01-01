//! The logos of well-known services, and LabTether's own. A service is found by its name or by
//! the name of its container image. `THIRD_PARTY_NOTICES.md` says where the files come from.

use std::borrow::Cow;

use gpui::{Img, SharedString, Styled, img, px};

use crate::tokens::light_theme_in_use;

struct Logo {
    /// The start of a name, in small letters and digits only.
    names: &'static [&'static str],
    path: &'static str,
    path_on_dark: &'static str,
    svg: &'static str,
    /// What is too dark to see on a dark sheet, and what takes its place there.
    on_dark: &'static [(&'static str, &'static str)],
}

/// Shapes without a colour of their own are black. Only for a file whose first tag has no `fill`:
/// with two of them it is not valid, and nothing is drawn.
const PLAIN_SHAPES: (&str, &str) = ("<svg ", "<svg fill=\"#ededef\" ");
const BLACK_SHAPES: (&str, &str) = ("fill=\"black\"", "fill=\"#ededef\"");

macro_rules! logos {
    ($($file:literal: $names:expr $(, $on_dark:expr)?;)+) => {
        &[$(Logo {
            names: &$names,
            path: concat!("logos/", $file, ".svg"),
            path_on_dark: concat!("logos/dark/", $file, ".svg"),
            svg: include_str!(concat!("logos/", $file, ".svg")),
            on_dark: logos!(@ $($on_dark)?),
        }),+]
    };
    (@ $on_dark:expr) => { &$on_dark };
    (@) => { &[] };
}

const LOGOS: &[Logo] = logos! {
    "argo-cd": ["argocd"];
    "audiobookshelf": ["audiobookshelf"];
    "caddy": ["caddy"];
    "cloudflare": ["cloudflare"];
    "dozzle": ["dozzle"];
    "frigate": ["frigate"], [PLAIN_SHAPES];
    "gitea": ["gitea"];
    "grafana": ["grafana"];
    "home-assistant": ["homeassistant", "hass"];
    "homepage": ["homepage"];
    "immich": ["immich"];
    "jellyfin": ["jellyfin"];
    "jetkvm": ["jetkvm"];
    "labtether": ["labtether"];
    "loki": ["loki"];
    "mealie": ["mealie"];
    "minio": ["minio"], [("#010000", "#ededef")];
    "mosquitto": ["mosquitto"];
    "navidrome": ["navidrome"];
    "netdata": ["netdata"];
    "nextcloud": ["nextcloud"];
    "node-red": ["nodered"];
    "ollama": ["ollama"], [BLACK_SHAPES];
    "paperless-ngx": ["paperless"], [("#17541f", "#4ca65c")];
    "pi-hole": ["pihole"];
    "plex": ["plex"];
    "portainer": ["portainer"], [BLACK_SHAPES];
    "postgres": ["postgres"];
    "prometheus": ["prometheus"];
    "proxmox": ["proxmox"], [PLAIN_SHAPES];
    "radarr": ["radarr"], [("#24292e", "#ededef")];
    "redis": ["redis"];
    "sabnzbd": ["sabnzbd"];
    "scrutiny": ["scrutiny"];
    "sonarr": ["sonarr"];
    "syncthing": ["syncthing"];
    "truenas": ["truenas"];
    "unifi": ["unifi"];
    "uptime-kuma": ["uptimekuma"], [("stroke-opacity:.51", "stroke-opacity:.15")];
    "vaultwarden": ["vaultwarden"], [PLAIN_SHAPES, ("#000", "#ededef")];
    "watchtower": ["watchtower"];
    "zigbee2mqtt": ["zigbee2mqtt"];
};

pub(crate) fn load(path: &str) -> Option<Cow<'static, [u8]>> {
    if let Some(logo) = LOGOS.iter().find(|logo| logo.path == path) {
        return Some(Cow::Borrowed(logo.svg.as_bytes()));
    }
    let logo = LOGOS.iter().find(|logo| logo.path_on_dark == path)?;
    let svg = logo
        .on_dark
        .iter()
        .fold(logo.svg.to_owned(), |svg, (dark, light)| {
            svg.replace(dark, light)
        });
    Some(Cow::Owned(svg.into_bytes()))
}

/// The logo of a service such as "Grafana", or of an image such as
/// "ghcr.io/immich-app/immich-server:v2". `None` for one that the app does not know.
pub fn service_logo(name: &str, size: f32) -> Option<Img> {
    let logo = find(name)?;
    let path = if light_theme_in_use() || logo.on_dark.is_empty() {
        logo.path
    } else {
        logo.path_on_dark
    };
    Some(
        img(SharedString::new_static(path))
            .size(px(size))
            .flex_none(),
    )
}

fn find(name: &str) -> Option<&'static Logo> {
    let image = name.rsplit('/').next().unwrap_or(name);
    let image = image.split([':', '@']).next().unwrap_or(image);
    starting_like(image).or_else(|| {
        name.split_whitespace().skip(1).find_map(|word| {
            LOGOS
                .iter()
                .find(|logo| logo.names.contains(&&*plain(word)))
        })
    })
}

fn starting_like(name: &str) -> Option<&'static Logo> {
    let name = plain(name);
    LOGOS
        .iter()
        .find(|logo| logo.names.iter().any(|known| name.starts_with(known)))
}

fn plain(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|letter| letter.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{LOGOS, find, load};

    /// Risk: a service gets the logo of another product, or none although the app has it.
    #[test]
    fn names_and_images_lead_to_their_own_logo() {
        for (name, path) in [
            ("Home Assistant", Some("logos/home-assistant.svg")),
            ("Pi-hole", Some("logos/pi-hole.svg")),
            ("Proxmox VE", Some("logos/proxmox.svg")),
            ("My Grafana", Some("logos/grafana.svg")),
            (
                "ghcr.io/immich-app/immich-server:v2",
                Some("logos/immich.svg"),
            ),
            ("ghcr.io/immich-app/postgres:16", Some("logos/postgres.svg")),
            ("Complex", None),
            ("", None),
        ] {
            assert_eq!(find(name).map(|logo| logo.path), path, "{name}");
        }
    }

    /// Risk: a black logo cannot be seen on a dark sheet because its file changed, or because
    /// the change left a file that cannot be drawn.
    #[test]
    fn every_change_for_dark_sheets_finds_its_colour() {
        for logo in LOGOS {
            assert!(load(logo.path).is_some());
            for (dark, _) in logo.on_dark {
                assert!(logo.svg.contains(dark), "{} has no {dark}", logo.path);
            }
            if logo.on_dark.is_empty() {
                continue;
            }
            let changed = load(logo.path_on_dark).unwrap();
            let svg = std::str::from_utf8(&changed).unwrap();
            let first_tag = svg.split('>').next().unwrap();
            let fills = first_tag.matches(" fill=").count();
            assert!(fills < 2, "{} is not valid on a dark sheet", logo.path);
        }
    }
}
