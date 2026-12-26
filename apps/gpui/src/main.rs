//! Rigel on GPUI: Rigel's desktop app, native.
//!
//!   cargo run --release                 # your current kubectl context
//!   cargo run --release -- --context X  # a specific context
//!   cargo run --release -- --demo       # a fake 5,000-pod cluster with constant churn
//!   cargo run --release -- --demo --pods 20000

// No console window behind the app on Windows (release builds). The hook and
// guard modes still get their stdio, since agent CLIs run them with pipes.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod modal;
mod api_removals;
mod checks;
mod chart_fix;
mod app;
mod app_update;
mod updater;
mod assets;
mod rigel_mark;
mod forwards;
mod platform;
mod gitops;
mod clean;
mod compare;
mod diff;
mod gitops_page;
mod assistant;
mod assistant_model;
mod assistant_page;
mod assistant_forms;
mod assistant_alerts;
mod assistant_autofix;
mod repo_suggest;
mod assistant_reports;
mod assistant_rules;
mod assistant_tabs;
mod assistant_talk;
mod audit;
mod catalog_page;
mod channels;
mod channels_page;
mod catalog_updates;
mod catalog_upgrade;
mod chat;
mod crash;
mod action_toast;
mod adopt;
mod rich_text;
mod clusters;
mod cloud_connect;
mod code_editor;
mod kinds;
mod logs_page;
mod helm;
mod helm_page;
mod helm_repos;
mod helm_settings;
mod input;
mod issues;
mod issues_page;
mod k8s_changelog;
mod posture;
mod list_empty;
mod list_parity;
mod model;
mod nav;
mod nodes;
mod overview_nodes;
mod panels;
mod pod_files;
mod pod_files_sheet;
mod pod_shell;
mod pods;
mod plugins;
mod prefs;
mod plugins_page;
mod pull_requests;
mod purge;
mod rbac;
mod rbac_page;
mod row_menu;
mod assistant_activity;
mod assistant_remote;
mod image_updates;
mod repo_fix;
mod settings_page;
mod shortcuts;
mod single_instance;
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
mod overview_tools;
mod rightsizing;
mod rightsizing_page;
mod source;
mod store;
mod terminal;
mod timeline;
mod timeline_cli;
mod timeline_demo;
mod timeline_setup;
mod timeline_page;
mod timeline_store;
mod theme;
mod ui;
mod related;
mod upgrade_handoff;
mod yaml_sheet;
mod yaml_schema;

use gpui::{
    App, AppContext, Bounds, Global, KeyBinding, Menu, MenuItem, OsAction, PromptLevel, SystemMenuType, TitlebarOptions, WindowBounds,
    WindowOptions, actions, prelude::*, px, size,
};

actions!(rigel, [Quit, About, OpenSettings, Hide, HideOthers, ShowAll, Minimize, Zoom, CloseWindow, ToggleFullScreen]);

/// What the first window was opened with, so the dock (on_reopen) and Reload
/// open the same cluster view again.
struct Launch {
    demo: bool,
    pods: usize,
    context: Option<String>,
}

impl Global for Launch {}

/// Open Rigel's main window with a fresh connection, like Electron's createWindow:
/// maximized, 960×640 at least, traffic lights inside the app's top bar.
pub fn open_main_window(cx: &mut App) {
    let l = cx.global::<Launch>();
    let source = source::Source::new(l.demo, l.pods, l.context.clone());
    let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Maximized(bounds)),
            window_min_size: Some(size(px(960.), px(640.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Rigel".into()),
                // Like Electron: hiddenInset on macOS (the traffic lights sit in the
                // app's own top bar), hidden on Windows (the top bar draws min/max/
                // close), and the system frame on Linux.
                appears_transparent: !cfg!(target_os = "linux"),
                traffic_light_position: Some(gpui::point(px(16.), px(15.))),
            }),
            app_id: Some("rigel".into()),
            focus: true,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| app::RigelApp::new(source, window, cx)),
    )
    .detach_and_log_err(cx);
    cx.activate(true);
}

/// Bring the existing window forward, or open one when every window was closed.
fn show_main_window(cx: &mut App) {
    match cx.windows().first() {
        Some(w) => {
            let _ = w.update(cx, |_, window, _| window.activate_window());
            cx.activate(true);
        }
        None => open_main_window(cx),
    }
}

/// Run `f` on the frontmost Rigel window.
fn with_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window, &mut App)) {
    if let Some(w) = cx.active_window().or_else(|| cx.windows().first().copied()) {
        let _ = w.update(cx, |_, window, cx| f(window, cx));
    }
}

fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu {
            name: "Rigel".into(),
            items: vec![
                MenuItem::action("About Rigel", About),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Rigel", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Rigel", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
                MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            ],
            disabled: false,
        },
        Menu { name: "View".into(), items: vec![MenuItem::action("Toggle Full Screen", ToggleFullScreen)], disabled: false },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
                MenuItem::separator(),
                MenuItem::action("Close", CloseWindow),
            ],
            disabled: false,
        },
    ]);
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().collect();
    // The guarded kubectl/helm/ssh shim; checked first and only as the first
    // argument, since the agent's own args follow it.
    if args.get(1).is_some_and(|a| a == "--guard") {
        std::process::exit(assistant::guard::run_guard(&args[2..]));
    }
    // `rigel watch …` / `rigel remind …` from an agent's shell (see watch.rs).
    if args.get(1).is_some_and(|a| a == "--rigel") {
        std::process::exit(assistant::watch::run_cli(&args[2..]));
    }
    if args.iter().any(|a| a == "--pretooluse-hook") {
        assistant::policy::run_hook();
        return;
    }
    // Launched from Finder/Dock, macOS hands apps a bare PATH; take the login
    // shell's, like Electron's fix-path, so claude, kubectl, helm, … resolve.
    platform::apply_login_path();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let launch = Launch {
        demo: args.iter().any(|a| a == "--demo"),
        pods: flag("--pods").and_then(|n| n.parse().ok()).unwrap_or(5000),
        // The rail's last pick (Electron's rigel.activeContext) when no --context.
        context: flag("--context").or_else(|| clusters::initial_context(&clusters::list_contexts(), clusters::Prefs::load().active.as_deref())),
    };

    // Relaunched by a self-update: let the old process exit first (it still
    // holds the single-instance port), then clear what it left behind.
    if let Some(pid) = flag("--after-update").and_then(|p| p.parse().ok()) {
        updater::wait_for_exit(pid);
    }
    updater::cleanup_previous();

    // One Rigel at a time: a second launch brings the running one forward.
    let Some(focus_requests) = single_instance::claim() else {
        return;
    };
    crash::install_hook();

    let application = gpui_platform::application().with_assets(assets::Assets);
    // macOS: closing the window keeps Rigel in the dock; clicking it opens a new one.
    application.on_reopen(show_main_window);
    application.run(move |cx: &mut App| {
        cx.text_system()
            .add_fonts(theme::FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect())
            .expect("bundled fonts");
        input::bind_keys(cx);
        code_editor::init(cx);
        cx.set_global(launch);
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
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        cx.on_action(|_: &Minimize, cx| with_window(cx, |w, _| w.minimize_window()));
        cx.on_action(|_: &Zoom, cx| with_window(cx, |w, _| w.zoom_window()));
        cx.on_action(|_: &ToggleFullScreen, cx| with_window(cx, |w, _| w.toggle_fullscreen()));
        cx.on_action(|_: &CloseWindow, cx| with_window(cx, |w, _| w.remove_window()));
        cx.on_action(|_: &OpenSettings, cx| {
            show_main_window(cx);
            if let Some(w) = cx.windows().first().and_then(|w| w.downcast::<app::RigelApp>()) {
                let _ = w.update(cx, |app, window, cx| app.open_panel(panels::Panel::Settings, window, cx));
            }
        });
        cx.on_action(|_: &About, cx| {
            with_window(cx, |w, cx| {
                let detail = format!("Version {}", app_update::current_version());
                let answer = w.prompt(PromptLevel::Info, "Rigel", Some(&detail), &["OK"], cx);
                cx.foreground_executor().spawn(async move { answer.await.ok() }).detach();
            })
        });
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("ctrl-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        ]);
        set_menus(cx);
        single_instance::listen(focus_requests, show_main_window, cx);
        open_main_window(cx);
    });
}
