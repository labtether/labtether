//! Settings -> Tailscale Serve & Funnel status section and live configuration dialog.

use gpui::{Context, Div, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_client_core::tailscale::{FUNNEL_PORTS, TailscaleServeMode, TailscaleStatus};
use labtether_ui_kit::{
    TextStyles, field_label, key_value, note, quiet_button, secondary_button, section,
    section_title, segment, segments, sheet, small,
};
use labtether_ui_state::forms::{Form, TailscaleForm};

use super::Ui;
use super::forms::{column, meaning};
use super::parts::on_click;
use crate::DesktopShell;

/// Admin-only Tailscale Serve / Funnel section on the Settings page.
pub(super) fn settings_section(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let state = ui.state;
    if !state.has_hub() || !state.is_full_admin() || state.rights.is_none() {
        return None;
    }
    let ts = state.admin.tailscale.as_ref()?;
    let configure = (ts.available && ts.backend_state == "Running").then(|| {
        let status = ts.clone();
        small(secondary_button("configure-tailscale", "Configure")).on_click(on_click(
            cx,
            move |shell, window, cx| {
                let form = Form::Tailscale(Box::new(TailscaleForm::new(status.clone())));
                shell.open_form(form, window, cx);
            },
        ))
    });
    let title = section_title("Tailscale Serve & Funnel").children(configure);
    let body = render_facts(ui, ts, cx);
    Some(section(title, body))
}

fn render_facts(ui: &Ui, ts: &TailscaleStatus, cx: &Context<DesktopShell>) -> Div {
    let exposure = if ts.serve_mode == TailscaleServeMode::Off {
        "Off".to_owned()
    } else if ts.tls_passthrough {
        format!(
            "{} on port {} (end-to-end PQ TLS 1.3)",
            ts.serve_mode.label(),
            ts.port
        )
    } else {
        format!("{} on port {}", ts.serve_mode.label(), ts.port)
    };
    let cert_expiry = ts.cert_expires_unix.map(|unix| {
        format!(
            "Renews automatically (valid until {})",
            ui.clock.short(unix)
        )
    });
    let url_row = ts.url.as_ref().map(|url| {
        let copied = url.clone();
        key_value(
            "Tailscale URL",
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().min_w(px(0.0)).text_mono().child(url.clone()))
                .child(
                    small(quiet_button("copy-tailscale-url", "Copy")).on_click(on_click(
                        cx,
                        move |shell, _, cx| {
                            shell.copy(copied.clone(), "the Tailscale URL", cx);
                        },
                    )),
                ),
        )
    });
    sheet()
        .px(px(16.0))
        .py(px(10.0))
        .child(key_value("Daemon", ts.backend_state.clone()))
        .children(ts.dns_name.clone().map(|dns| key_value("MagicDNS", dns)))
        .child(key_value("Exposure", exposure))
        .children(url_row)
        .children(ts.available.then(|| {
            key_value(
                "Funnel ACL",
                if ts.funnel_available {
                    "Allowed"
                } else {
                    "Disabled in ACL"
                },
            )
        }))
        .children(cert_expiry.map(|exp| key_value("Certificate", exp)))
        .children(ts.error.clone().map(|err| note(err).px(px(0.0))))
}

/// Dialog body for choosing Off / Tailnet only (Serve) / Public HTTPS (Funnel) and port.
pub(super) fn dialog_body(form: &TailscaleForm, cx: &Context<DesktopShell>) -> Div {
    let modes = TailscaleServeMode::ALL.into_iter().map(|mode| {
        let id = format!("tailscale-mode-{}", mode.slug());
        segment(id, mode.label(), form.mode == mode).on_click(on_click(cx, move |shell, _, cx| {
            shell.change_form(
                move |open| {
                    if let Form::Tailscale(ts) = open {
                        ts.mode = mode;
                    }
                },
                cx,
            );
        }))
    });
    let ports = (form.mode != TailscaleServeMode::Off).then(|| {
        let buttons = FUNNEL_PORTS.into_iter().map(|port| {
            segment(
                format!("tailscale-port-{port}"),
                port.to_string(),
                form.port == port,
            )
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.change_form(
                    move |open| {
                        if let Form::Tailscale(ts) = open {
                            ts.port = port;
                        }
                    },
                    cx,
                );
            }))
        });
        field_label(
            "HTTPS port",
            div().flex().child(segments().children(buttons)),
        )
    });
    let hint = match form.mode {
        TailscaleServeMode::Off => {
            "Removes LabTether from Tailscale Serve and Funnel. Other Tailscale services stay untouched."
        }
        TailscaleServeMode::Serve => {
            "Publishes this Hub privately to devices on your tailnet over HTTPS with no router port forwarding."
        }
        TailscaleServeMode::Funnel if !form.status.funnel_available => {
            "Tailscale Funnel is currently blocked by your tailnet ACL policy. Enable the funnel attribute in the Tailscale admin console before saving."
        }
        TailscaleServeMode::Funnel => {
            "Exposes this Hub publicly on the internet via Tailscale Funnel. Use strong passwords, 2FA, or SSO."
        }
    };
    let tls_note = (form.mode != TailscaleServeMode::Off && form.status.tls_passthrough).then_some(
        "LABTETHER_TLS_MODE=tailscale is active: Tailscale forwards raw TLS directly to the Hub so clients keep end-to-end post-quantum TLS 1.3.",
    );
    column()
        .child(field_label(
            "Exposure",
            div().flex().child(segments().children(modes)),
        ))
        .children(ports)
        .child(meaning(hint))
        .children(tls_note.map(meaning))
}
