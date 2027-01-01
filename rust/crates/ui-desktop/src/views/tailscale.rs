//! Settings -> Tailscale Serve & Funnel status section and live configuration dialog.

use gpui::{
    Context, Div, ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
    px,
};
use labtether_client_core::tailscale::{FUNNEL_PORTS, TailscaleServeMode, TailscaleStatus};
use labtether_ui_kit::{
    field_label, key_value, note, quiet_button, secondary_button, section, section_title, segment,
    segments, sheet, small,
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
    let title = section_title("Tailscale").children(configure);
    let body = render_facts(ui, ts, cx);
    Some(section(title, body))
}

/// What Tailscale says about itself.
fn backend_words(state: &str) -> String {
    match state {
        "NeedsLogin" => "Needs sign-in",
        "NeedsMachineAuth" => "Needs approval in the Tailscale admin console",
        "NoState" => "Starting",
        "Unavailable" => "Not available",
        other => other,
    }
    .to_owned()
}

fn render_facts(ui: &Ui, ts: &TailscaleStatus, cx: &Context<DesktopShell>) -> Div {
    let is_on = ts.serve_mode != TailscaleServeMode::Off;
    let access = if is_on {
        format!("{} on port {}", ts.serve_mode.label(), ts.port)
    } else {
        ts.serve_mode.label().to_owned()
    };
    let certificate = ts
        .cert_expires_unix
        .map(|unix| format!("Valid until {}, renewed by the Hub", ui.clock.short(unix)));
    let address = ts.url.as_ref().map(|url| {
        let copied = url.clone();
        let copy = small(quiet_button("copy-tailscale-url", "Copy")).my(px(-4.0));
        key_value(
            "Address",
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(div().min_w(px(0.0)).child(url.clone()))
                .child(copy.on_click(on_click(cx, move |shell, _, cx| {
                    shell.copy(copied.clone(), "the Tailscale address", cx);
                }))),
        )
    });
    // The address holds the name already.
    let name = ts.dns_name.clone().filter(|_| address.is_none());
    let funnel = if ts.funnel_available {
        "Allowed"
    } else {
        "Not allowed by the tailnet policy"
    };
    sheet()
        .px(px(16.0))
        .py(px(10.0))
        .child(key_value("Status", backend_words(&ts.backend_state)))
        .when(ts.available, |rows| rows.child(key_value("Access", access)))
        .children(address)
        .children(name.map(|name| key_value("MagicDNS", name)))
        .when(is_on && ts.tls_passthrough, |rows| {
            rows.child(key_value(
                "Encryption",
                "Post-quantum TLS 1.3, end to end with the Hub",
            ))
        })
        .children(certificate.map(|words| key_value("Certificate", words)))
        .when(ts.available, |rows| rows.child(key_value("Funnel", funnel)))
        .children(ts.error.clone().map(|error| note(error).px(px(0.0))))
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
            "Tailscale no longer leads to this Hub. Other Tailscale services stay as they are."
        }
        TailscaleServeMode::Serve => "Devices on your tailnet can open this Hub. Nobody else can.",
        TailscaleServeMode::Funnel if !form.status.funnel_available => {
            "Your tailnet policy does not allow Funnel. Add the funnel attribute in the Tailscale admin console first."
        }
        TailscaleServeMode::Funnel => {
            "Everybody on the internet can open the sign-in page of this Hub. Use strong passwords and two-factor sign-in."
        }
    };
    let tls_note = (form.mode != TailscaleServeMode::Off && form.status.tls_passthrough).then_some(
        "Tailscale passes the connection on unopened, so it stays post-quantum TLS 1.3 up to the Hub.",
    );
    column()
        .child(field_label(
            "Access",
            div().flex().child(segments().children(modes)),
        ))
        .children(ports)
        .child(meaning(hint))
        .children(tls_note.map(meaning))
}
