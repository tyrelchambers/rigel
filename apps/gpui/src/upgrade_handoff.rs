//! Upgrades that take more than one command go to the agent: versions to stop
//! at on the way, hand steps, or a dependency to move first
//! (`catalog_upgrade::multi_step`). The confirm sheet shows this instead of a
//! command: what the upgrade involves, and a button that starts a chat which
//! plans it and raises one action per step, each with its own review. With no
//! agent connected the button opens Settings → Agents.

use gpui::prelude::*;
use gpui::{AnyElement, Context, MouseButton, Window};

use crate::actions::{self, Action, Confirm};
use crate::app::RigelApp;
use crate::catalog_upgrade::{Notes, Plan, Upgrade};
use crate::modal::{self, Kind};
use crate::panels::Panel;
use crate::theme as t;
use crate::ui::{self, sans};

/// The step the app can still run on its own, when that's safe.
#[derive(Clone, Debug, PartialEq)]
pub enum Single {
    /// The Apps page's own update of this app to `latest`, or its next stop.
    App { app_id: String, latest: String },
    Action(Box<Action>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    /// What the agent is told.
    pub prompt: String,
    /// What the chat shows for it.
    pub display: String,
    pub notes: Notes,
    /// (button label, what it runs)
    pub single: Option<(String, Single)>,
}

/// An app's upgrade, as both the Apps page and a Checks finding know it.
pub struct Upgrading<'a> {
    pub name: &'a str,
    pub rules: &'a Upgrade,
    pub current: Option<&'a str>,
    pub latest: &'a str,
    /// What runs now, one line each.
    pub running: Vec<String>,
}

/// The confirm-sheet action that offers the hand-off.
pub fn action(up: &Upgrading, single: Option<(String, Single)>) -> Action {
    let notes = crate::catalog_upgrade::notes(up.rules, up.current, up.latest, None, None, &Plan { by_agent: true, ..Plan::default() });
    let from = up.current.map(|c| format!(" from {c}")).unwrap_or_default();
    Action {
        label: Some(format!("Upgrade {} to {}", up.name, up.latest)),
        handoff: Some(Box::new(Handoff { prompt: prompt(up, &notes), display: format!("Upgrade {}{from} to {}, step by step.", up.name, up.latest), notes, single })),
        ..Action::new("ui:handoff")
    }
}

fn prompt(up: &Upgrading, notes: &Notes) -> String {
    let from = up.current.map(|c| format!(" from {c}")).unwrap_or_default();
    format!(
        "Upgrade {name}{from} to {latest}. This can't be done in one command, so plan it and carry it out one step at a time.\n\n\
         What's running:\n{running}\n\n\
         What Rigel's catalog knows about upgrading {name} (checked {checked}, so upstream may have moved on):\n{rules}\n\n\
         How to go about it:\n\
         1. Look at what's running and read the upgrade guide and release notes if you can reach them. Then list the steps: every version to stop at, and what has to change or be migrated at each. Say so if you couldn't confirm something.\n\
         2. Back up the app's data before the first change, and check that the backup finished. If you can't see a way to back it up, tell me and ask before going on.\n\
         3. Do one step at a time. Raise the action for that step only, and before the next one check that it worked: pods ready, migrations finished, no errors in the logs. Watch it if it takes long.\n\
         4. Never skip a required stop. If a step fails, stop there, tell me what happened and what the way back is.",
        name = up.name,
        latest = up.latest,
        running = up.running.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n"),
        checked = notes.checked,
        rules = notes.markdown(),
    )
}

/// The primary button: start the chat, or go connect an agent first.
pub fn run(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    let Some(h) = app.confirm.as_ref().and_then(|c| c.action.handoff.clone()) else { return };
    actions::close(app, window, cx);
    if app.chat.read(cx).agent_ready() == Some(false) {
        app.navigate(Panel::Settings);
        app.pages.settings.update(cx, |s, cx| {
            s.tab = crate::settings_page::Tab::Agents;
            cx.notify();
        });
    } else {
        app.chat_open = true;
        app.chat.update(cx, |c, cx| c.submit(h.prompt, Some(h.display), true, false, cx));
    }
    cx.notify();
}

fn run_single(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    let Some((_, single)) = app.confirm.as_ref().and_then(|c| c.action.handoff.clone()).and_then(|h| h.single) else { return };
    actions::close(app, window, cx);
    match single {
        Single::App { app_id, latest } => app.pages.catalog.update(cx, |c, cx| c.update_directly(&app_id, &latest, cx)),
        Single::Action(a) => actions::open_confirm(app, *a, window, cx),
    }
}

/// `ready` is whether an agent is connected (None while that's still loading).
pub fn render(c: &Confirm, h: &Handoff, ready: Option<bool>, cx: &mut Context<RigelApp>) -> AnyElement {
    let connected = ready != Some(false);
    let how = if connected {
        "The agent plans the steps, then does them one at a time and checks each one. You approve every change before it runs."
    } else {
        "An AI agent can do this one step at a time, with your approval for each change. Connect one to get started."
    };
    let primary = if connected {
        modal::action_button("handoff-go", Some("rigel"), "Hand to agent", Kind::Run, true)
    } else {
        modal::action_button("handoff-go", Some("settings"), "Connect an agent", Kind::Run, true)
    };
    let footer = modal::footer(false)
        .child(ui::button("handoff-cancel", None, "Cancel").on_click(cx.listener(|this, _, window, cx| actions::close(this, window, cx))))
        .children(h.single.as_ref().map(|(label, _)| ui::button("handoff-single", None, label.clone()).on_click(cx.listener(|this, _, window, cx| run_single(this, window, cx)))))
        .child(primary.on_click(cx.listener(|this, _, window, cx| run(this, window, cx))));
    modal::backdrop("handoff-backdrop")
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| actions::close(this, window, cx)))
        .child(
            modal::tall(modal::card("handoff", modal::WIDE, Kind::Run))
                .child(modal::header("list-checks", c.action.title(), None, Some("This upgrade takes more than one step.".into()), Kind::Run))
                .child(
                    modal::sections("handoff-sections")
                        .children(modal::upgrade_sections(&h.notes))
                        .child(modal::section("How the agent does it").child(sans(12.5).line_height(gpui::px(19.)).text_color(t::fg2()).child(how)))
                        .children(modal::upgrade_links(&h.notes)),
                )
                .child(footer),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_has_what_the_agent_needs() {
        let app = crate::catalog_page::catalog().iter().find(|a| a.id == "gitlab").unwrap();
        let rules = app.install.as_ref().unwrap().upgrade.as_ref().unwrap();
        let up = Upgrading { name: &app.name, rules, current: Some("10.0.1"), latest: "10.9.0", running: vec!["Helm release \"gl\" in namespace \"ci\"".into()] };
        let a = action(&up, None);
        let h = a.handoff.unwrap();
        assert_eq!(h.display, "Upgrade GitLab from 10.0.1 to 10.9.0, step by step.");
        for want in ["Upgrade GitLab from 10.0.1 to 10.9.0.", "- Helm release \"gl\" in namespace \"ci\"", "- Versions to go through: 10.0.1, then 10.2, then 10.5, then 10.8, then 10.9.0", "- Back up first", "https://docs.gitlab.com"] {
            assert!(h.prompt.contains(want), "missing {want} in:\n{}", h.prompt);
        }
    }
}
