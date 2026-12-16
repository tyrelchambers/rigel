//! Rigel on GPUI: a prototype of Rigel's main screens as a native app.
//!
//!   cargo run --release                 # your current kubectl context
//!   cargo run --release -- --context X  # a specific context
//!   cargo run --release -- --demo       # a fake 5,000-pod cluster with constant churn
//!   cargo run --release -- --demo --pods 20000

// No console window behind the app on Windows (release builds). The hook and
// guard modes still get their stdio, since agent CLIs run them with pipes.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod app;
mod app_update;
mod assets;
mod forwards;
mod platform;
mod gitops;
mod gitops_page;
mod assistant;
mod assistant_model;
mod assistant_page;
mod assistant_forms;
mod assistant_alerts;
mod assistant_autofix;
mod assistant_reports;
mod assistant_rules;
mod assistant_tabs;
mod catalog_page;
mod channels;
mod channels_page;
mod catalog_updates;
mod chat;
mod code_editor;
mod kinds;
mod logs_page;
mod helm;
mod helm_page;
mod input;
mod issues;
mod issues_page;
mod list_parity;
mod model;
mod nodes;
mod panels;
mod pods;
mod plugins;
mod plugins_page;
mod purge;
mod rbac;
mod rbac_page;
mod rbac_policy;
mod row_menu;
mod assistant_permissions;
mod image_updates;
mod repo_fix;
mod settings_page;
mod shortcuts;
mod accounts;
mod accounts_page;
mod apply_page;
mod compose;
mod compose_page;
mod ledger;
mod backups;
mod databases;
mod deployments;
mod deployment_dialogs;
mod config_logic;
mod config_usage;
mod config_editors;
mod connectivity;
mod events;
mod manifest_edit;
mod metrics_install;
mod rightsizing;
mod rightsizing_page;
mod source;
mod store;
mod terminal;
mod theme;
mod ui;
mod related;
mod yaml_sheet;

use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions, prelude::*, px,
    size,
};

actions!(rigel, [Quit]);

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().collect();
    // The guarded kubectl/helm/ssh shim; checked first and only as the first
    // argument, since the agent's own args follow it.
    if args.get(1).is_some_and(|a| a == "--guard") {
        std::process::exit(assistant::guard::run_guard(&args[2..]));
    }
    if args.iter().any(|a| a == "--pretooluse-hook") {
        assistant::policy::run_hook();
        return;
    }
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let source = source::Source::new(
        args.iter().any(|a| a == "--demo"),
        flag("--pods").and_then(|n| n.parse().ok()).unwrap_or(5000),
        flag("--context"),
    );

    gpui_platform::application().with_assets(assets::Assets).run(move |cx: &mut App| {
        cx.text_system()
            .add_fonts(theme::FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect())
            .expect("bundled fonts");
        input::bind_keys(cx);
        code_editor::init(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // Like Electron: closing the last window quits, except on macOS.
        if !platform::MAC {
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        }
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Rigel (GPUI prototype)".into()),
                    // Like Electron: hiddenInset on macOS (the traffic lights sit in the
                    // app's own top bar), hidden on Windows (the top bar draws min/max/
                    // close), and the system frame on Linux.
                    appears_transparent: !cfg!(target_os = "linux"),
                    traffic_light_position: Some(gpui::point(px(16.), px(15.))),
                }),
                app_id: Some("rigel".into()),
                window_min_size: Some(size(px(960.), px(640.))),
                focus: true,
                ..Default::default()
            },
            |window, cx| cx.new(|cx| app::RigelApp::new(source, window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
