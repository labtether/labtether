//! Compose stacks: the list, and one of them with its containers and its last run.

use std::collections::HashMap;

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use labtether_client_core::stacks::{StackContainer, StackList, StackRecord, StackRun};
use labtether_ui_kit::{
    ButtonKind, Icon, RowMenu, TextStyles, Tone, clickable, detail_panel, empty_state, key_value,
    link, primary_button, secondary_button, section_title, small, solid, tall_row, theme,
    two_lines,
};
use labtether_ui_state::docker::{ContainerKey, DockerAction, DockerVerb, StackKey};
use labtether_ui_state::{ContainerItem, HubAction, Target};

use super::container::row_of_buttons;
use super::{line, not_there, registries, toolbar, without_healthy};
use crate::DesktopShell;
use crate::views::long_list::{Row, equal_rows};
use crate::views::parts::{
    ActionMenu, DOT, close_panel, device_link, hub_button, on_click, state_word,
};
use crate::views::services::{logo_tile, place_and_state};
use crate::views::{PageView, Ui};

const NO_CONTAINERS: &str = "No containers";

fn list<'a>(ui: &Ui<'a>) -> Option<&'a StackList> {
    ui.state.infra.docker.stacks.as_ref()?.as_ref().ok()
}

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let docker = &ui.state.infra.docker;
    let list = list(ui);
    let can_run = list.is_some_and(|list| !list.devices.is_empty());
    let empty = || {
        let why = if can_run {
            ""
        } else {
            "No connected device has Docker Compose."
        };
        empty_state("No stacks", why)
    };
    let stack_row: Row = |ui, index, cx| {
        let stack = self::list(ui)?.stacks.get(index)?;
        Some(row(ui, stack, cx).into_any_element())
    };
    let page = match list.map_or(0, |list| list.stacks.len()) {
        0 => not_there(ui, &docker.stacks, empty, cx),
        count => equal_rows("stacks", count, None, stack_row, cx),
    };
    let page = page.action(registries::button(cx));
    let page = if can_run && ui.state.can("docker-admin:write") {
        page.action(
            primary_button("deploy-stack", "Deploy stack")
                .on_click(on_click(cx, |shell, window, cx| {
                    shell.new_stack(window, cx)
                })),
        )
    } else {
        page
    };
    let problems = list.into_iter().flat_map(|list| &list.problems);
    let problems = problems.map(|problem| line(Tone::Bad, problem.clone()));
    let page = page.toolbar(toolbar(ui, None, cx).children(problems));
    if docker.show_registries {
        return page.panel("docker-registries", Some(registries::panel(ui, cx)));
    }
    let key = docker.selected_stack.as_ref();
    let key = key.map_or_else(String::new, |key| {
        format!("stack-{}-{}", key.place, key.name)
    });
    let chosen = docker.selected_stack();
    page.panel(key, chosen.map(|stack| details(ui, stack, cx)))
}

fn is_running(container: &StackContainer) -> bool {
    container.state == "running"
}

/// A container that did its work and ended, such as one that prepares a database.
fn is_finished(container: &StackContainer) -> bool {
    container.status.starts_with("Exited (0)")
}

/// How a stack does, in a word.
fn state_of(stack: &StackRecord) -> (Tone, String) {
    if let Some(run) = stack.last_run.as_ref().filter(|run| run.ok.is_none()) {
        return (Tone::Neutral, run_words(run).to_owned());
    }
    let running = stack.containers.iter().filter(|it| is_running(it)).count();
    let expected = stack
        .containers
        .iter()
        .filter(|it| !is_finished(it))
        .count();
    match (running, expected) {
        _ if stack.containers.is_empty() => (Tone::Neutral, NO_CONTAINERS.to_owned()),
        (0, _) => (Tone::Neutral, "Stopped".to_owned()),
        (running, expected) if running == expected => (Tone::Ok, "Running".to_owned()),
        _ => (Tone::Warn, format!("{running} of {expected} running")),
    }
}

fn run_words(run: &StackRun) -> &'static str {
    let [done, failed, goes_on] = match run.action.as_str() {
        "start" => ["Started", "Start failed", "Starting"],
        "stop" => ["Stopped", "Stop failed", "Stopping"],
        "update" => ["Updated", "Update failed", "Updating"],
        "remove" => ["Removed", "Remove failed", "Removing"],
        _ => ["Deployed", "Deploy failed", "Deploying"],
    };
    match run.ok {
        Some(true) => done,
        Some(false) => failed,
        None => goes_on,
    }
}

fn row(ui: &Ui, stack: &StackRecord, cx: &Context<DesktopShell>) -> impl IntoElement {
    let key = StackKey::of(stack);
    let selected = ui.state.infra.docker.selected_stack.as_ref() == Some(&key);
    let (tone, state) = state_of(stack);
    let count = match stack.containers.len() {
        0 => NO_CONTAINERS.to_owned(),
        1 => "1 container".to_owned(),
        count => format!("{count} containers"),
    };
    let about = if stack.managed {
        count
    } else {
        format!("{count}{DOT}Made elsewhere")
    };
    let label = format!("{}, {state}", stack.name);
    // What is wrong takes the place of the rest, and a stack that runs needs no word.
    let (detail, word) = match tone {
        Tone::Warn | Tone::Bad => (state, None),
        Tone::Ok => (about, None),
        // The row says already that it has none.
        Tone::Neutral if stack.containers.is_empty() && state == NO_CONTAINERS => (about, None),
        Tone::Neutral => (about, Some(state)),
    };
    let place = place_and_state(stack.host_name.clone(), tone, Some(detail));
    let id = format!("stack-row-{}-{}", key.place, key.name);
    let menu = menu(
        ui,
        format!("stack-menu-{}-{}", key.place, key.name),
        stack,
        cx,
    );
    clickable(tall_row(id), selected)
        .aria_label(label)
        .child(logo_tile([&*stack.name], Icon::Containers, 32.0, tone))
        .child(two_lines(stack.name.clone(), place))
        .children(word.map(|word| state_word(tone, word)))
        .child(div().flex_none().w(px(28.0)).children(menu))
        .on_click(on_click(cx, move |shell, _, cx| {
            let docker = &mut shell.state.infra.docker;
            docker.show_registries = false;
            docker.select_stack(Some(key.clone()));
            cx.notify();
        }))
}

fn details(ui: &Ui, stack: &StackRecord, cx: &Context<DesktopShell>) -> Div {
    let (tone, state) = state_of(stack);
    let host = match &stack.device_id {
        Some(id) => device_link(ui, "stack-host", id, &stack.host_name, cx),
        None => div().child(stack.host_name.clone()).into_any_element(),
    };
    let mut facts = vec![key_value("Host", host)];
    if stack.has_env {
        facts.push(key_value(".env file", "Saved"));
    }
    if !stack.managed {
        facts.push(key_value("Made", "Elsewhere"));
    }
    if let Some(file) = &stack.file {
        facts.push(key_value("Compose file", file.clone()));
    }
    let listed_by_id: HashMap<&str, &ContainerItem> = if stack.containers.is_empty() {
        HashMap::new()
    } else {
        ui.state
            .infra
            .containers
            .iter()
            .map(|c| (c.id.as_str(), c))
            .collect()
    };
    let containers = stack
        .containers
        .iter()
        .map(|item| container(listed_by_id.get(item.id.as_str()).copied(), item, cx));
    let has_containers = !stack.containers.is_empty();
    let panel = detail_panel(stack.name.clone(), close_panel(cx))
        .debug_selector(|| "stack-detail".to_owned())
        .child(state_word(tone, state))
        .children(buttons(ui, stack, cx))
        .child(div().flex().flex_col().children(facts))
        .children(has_containers.then(|| section_title("Containers")))
        .children(containers);
    match &stack.last_run {
        Some(run) => panel.children(last_run(ui, run)),
        None => panel,
    }
}

/// What a person can do with a stack now.
struct Choices {
    edit: bool,
    start: Option<HubAction>,
    stop: Option<HubAction>,
    update: Option<HubAction>,
    remove: bool,
}

/// Nothing while a change goes on. Without Compose on the host, only its containers can be
/// started and stopped.
fn choices(ui: &Ui, stack: &StackRecord) -> Option<Choices> {
    let device = stack.device_id.as_ref()?;
    if stack.last_run.as_ref().is_some_and(|run| run.ok.is_none()) {
        return None;
    }
    let running = stack.containers.iter().any(is_running);
    let all_running = running
        && stack
            .containers
            .iter()
            .all(|it| is_running(it) || is_finished(it));
    let action = |verb| {
        HubAction::Docker(DockerAction {
            verb,
            target: Target::new(&*stack.name, &*stack.name),
            place: Target::new(&**device, &*stack.host_name),
        })
    };
    Some(Choices {
        edit: stack.managed
            && ui.state.can("docker-admin:write")
            && ui.state.can("docker-admin:read"),
        start: (!all_running).then(|| action(DockerVerb::StartStack)),
        stop: running.then(|| action(DockerVerb::StopStack)),
        update: stack.managed.then(|| action(DockerVerb::UpdateStack)),
        remove: ui.state.can("docker:write"),
    })
}

fn remove_item<'a>(menu: ActionMenu<'a>, stack: &StackRecord) -> ActionMenu<'a> {
    let stack = stack.clone();
    menu.danger_item("Remove", move |shell, window, cx| {
        shell.ask_to_remove_stack(&stack, window, cx)
    })
}

/// The menu at the end of a row.
fn menu(ui: &Ui, id: String, stack: &StackRecord, cx: &Context<DesktopShell>) -> Option<RowMenu> {
    let choices = choices(ui, stack)?;
    let edited = stack.clone();
    let menu = ActionMenu::new(ui, id, &stack.name, cx).when(choices.edit, |menu| {
        menu.item("Edit", move |shell, window, cx| {
            shell.edit_stack(&edited, window, cx)
        })
    });
    [choices.start, choices.stop, choices.update]
        .into_iter()
        .flatten()
        .fold(menu, ActionMenu::hub)
        .when(choices.remove, |menu| remove_item(menu, stack))
        .build()
}

/// The same in the details of the stack, with the usual ones as buttons.
fn buttons(ui: &Ui, stack: &StackRecord, cx: &Context<DesktopShell>) -> Option<Div> {
    let choices = choices(ui, stack)?;
    let button =
        |id, action: Option<HubAction>| hub_button(ui, id, action?, ButtonKind::Secondary, cx);
    let edited = stack.clone();
    let edit = choices.edit.then(|| {
        small(secondary_button("stack-edit", "Edit"))
            .on_click(on_click(cx, move |shell, window, cx| {
                shell.edit_stack(&edited, window, cx)
            }))
    });
    let menu = ActionMenu::new(ui, "stack-more", &stack.name, cx)
        .when(choices.remove, |menu| remove_item(menu, stack))
        .build();
    let buttons = [
        edit,
        button("stack-start", choices.start),
        button("stack-stop", choices.stop),
        button("stack-update", choices.update),
    ];
    Some(
        row_of_buttons()
            .children(buttons.into_iter().flatten())
            .children(menu),
    )
}

/// A container of the stack. Its name opens it when a Docker host lists it, too.
fn container(
    listed: Option<&ContainerItem>,
    item: &StackContainer,
    cx: &Context<DesktopShell>,
) -> Div {
    let name = match listed.and_then(ContainerKey::of) {
        Some(key) => link(format!("stack-container-{}", item.name), item.name.clone())
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.select_container(key.clone(), cx);
            }))
            .into_any_element(),
        None => div().truncate().child(item.name.clone()).into_any_element(),
    };
    let tone = if is_running(item) || is_finished(item) {
        Tone::Ok
    } else if item.state == "restarting" {
        Tone::Warn
    } else {
        Tone::Neutral
    };
    div()
        .flex()
        .flex_col()
        .text_body()
        .child(name)
        .child(state_word(tone, without_healthy(&item.status).to_owned()).truncate())
}

fn last_run(ui: &Ui, run: &StackRun) -> Vec<gpui::AnyElement> {
    let mut words = run_words(run).to_owned();
    let time = run.finished_unix.unwrap_or(run.started_unix);
    if run.ok.is_some() {
        words = format!("{words} at {}", ui.clock.short(time));
    }
    let tone = if run.ok == Some(false) {
        Tone::Bad
    } else {
        Tone::Neutral
    };
    let mut parts = vec![
        section_title("Last run").into_any_element(),
        state_word(tone, words).into_any_element(),
    ];
    let output = match &ui.state.infra.docker.output {
        Some(Ok(answer)) => answer.output.trim(),
        Some(Err(reason)) => reason,
        None => "",
    };
    if !output.is_empty() {
        parts.push(output_block("stack-output", output, 240.0).into_any_element());
    }
    parts
}

/// What Compose wrote.
pub(super) fn output_block(id: &'static str, output: &str, height: f32) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .flex_col()
        .flex_none()
        .max_h(px(height))
        .overflow_y_scroll()
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(solid(theme().field_line))
        .bg(solid(theme().sunk))
        .child(div().text_mono().child(output.to_owned()))
}
