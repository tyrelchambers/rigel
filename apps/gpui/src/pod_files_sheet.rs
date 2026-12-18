//! The pod file browser sheet: a container's directories with a breadcrumb,
//! sortable rows and a filter; Download (files and folders) into Downloads,
//! Upload through the confirm sheet, a read-only preview of small text files
//! (editable on a volume, saved back through the same confirm sheet), and
//! "Download volume" for a mounted claim. Logic lives in `pod_files.rs`.
//!
//! When the image has no `ls` or `tar`, the sheet offers a busybox debug
//! container and browses through it once the pod shows it running.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AnyElement, Context, Entity, EventEmitter, FontWeight, PathPromptOptions, SharedString, Subscription, Window, div, prelude::*, px, relative};
use serde_json::Value;

use crate::action_toast::ActionToasts;
use crate::actions::Action;
use crate::code_editor::{CodeEditor, detect_language};
use crate::input::{InputEvent, TextInput};
use crate::model::Key;
use crate::pod_files::{self as pf, Entry, Failure, Kind, Storage, Target};
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// The app handles every page's events in one place (`app/pages.rs`).
pub type FilesEvent = crate::app::PageEvent;

/// Rows drawn at most (a huge directory shows a note past this).
const MAX_ROWS: usize = 2000;

enum List {
    Loading,
    Failed(Failure),
    Ready(Vec<Entry>),
}

enum PreviewState {
    Loading,
    Failed(String),
    Ready(String),
}

struct Preview {
    path: String,
    size: u64,
    state: PreviewState,
    editor: CodeEditor,
    editing: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Size,
    Modified,
}

pub struct FilesSheet {
    key: Option<Key>,
    container: String,
    context: String,
    demo: bool,
    /// Browsing through this debug container (paths under /proc/1/root).
    via: Option<String>,
    /// A debug container was requested; switch to it once it runs.
    waiting_debug: bool,
    path: String,
    list: List,
    /// The listing that failed with NotDir came from a symlink.
    link_file: Option<String>,
    sort: Sort,
    desc: bool,
    filter: Entity<TextInput>,
    preview: Option<Preview>,
    /// The pod as of the last render (volumes, debug containers).
    pod: Option<Arc<Value>>,
    /// Last path per (context, namespace, pod, container), for this session.
    last: HashMap<(String, String, String, String), String>,
    toasts: Entity<ActionToasts>,
    seq: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<FilesEvent> for FilesSheet {}

impl FilesSheet {
    pub fn new(toasts: Entity<ActionToasts>, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| TextInput::new("Filter", cx));
        let subs = vec![cx.subscribe(&filter, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
            InputEvent::Cancel => this.close(cx),
            _ => cx.notify(),
        })];
        FilesSheet {
            key: None,
            container: String::new(),
            context: String::new(),
            demo: false,
            via: None,
            waiting_debug: false,
            path: "/".into(),
            list: List::Loading,
            link_file: None,
            sort: Sort::Name,
            desc: false,
            filter,
            preview: None,
            pod: None,
            last: HashMap::new(),
            toasts,
            seq: 0,
            _subs: subs,
        }
    }

    pub fn is_open(&self) -> bool {
        self.key.is_some()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.key = None;
        self.preview = None;
        cx.notify();
    }

    /// Escape: leave the preview first, then the sheet.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.preview = None;
            cx.notify();
        } else {
            self.close(cx);
        }
    }

    /// Open the browser on one container of a pod, at its last path.
    pub fn open(&mut self, key: Key, container: String, context: String, demo: bool, cx: &mut Context<Self>) {
        let remembered = self.last.get(&(context.clone(), key.0.clone(), key.1.clone(), container.clone())).cloned();
        self.key = Some(key);
        self.container = container;
        self.context = context;
        self.demo = demo;
        self.via = None;
        self.waiting_debug = false;
        self.preview = None;
        self.filter.update(cx, |f, cx| f.set_text("", cx));
        self.go(remembered.unwrap_or_else(|| "/".into()), cx);
    }

    fn target(&self) -> Option<Target> {
        let key = self.key.as_ref()?;
        Some(Target { context: self.context.clone(), namespace: key.0.clone(), pod: key.1.clone(), container: self.container.clone(), via: self.via.clone() })
    }

    /// Show a directory.
    fn go(&mut self, path: String, cx: &mut Context<Self>) {
        self.link_file = None;
        self.go_inner(path, cx);
    }

    fn go_inner(&mut self, path: String, cx: &mut Context<Self>) {
        self.path = pf::normalize(&path);
        self.preview = None;
        self.filter.update(cx, |f, cx| f.set_text("", cx));
        if let Some(key) = &self.key {
            self.last.insert((self.context.clone(), key.0.clone(), key.1.clone(), self.container.clone()), self.path.clone());
        }
        self.reload(cx);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        let seq = self.seq;
        if self.demo {
            self.list = match pf::demo_ls(&self.path) {
                Some(out) => List::Ready(pf::parse_ls(out)),
                None => List::Failed(Failure::NotFound),
            };
            cx.notify();
            return;
        }
        let Some(t) = self.target() else { return };
        self.list = List::Loading;
        let path = self.path.clone();
        let task = cx.background_spawn(async move { pf::list(&t, &path) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                this.list = match r {
                    Ok(e) => List::Ready(e),
                    Err(f) => List::Failed(f),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Open a file in the preview.
    fn preview(&mut self, path: String, size: u64, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.rsplit('/').next().unwrap_or_default().to_string();
        let editor = CodeEditor::code("", detect_language(&name, ""), window, cx);
        self.seq += 1;
        let seq = self.seq;
        self.preview = Some(Preview { path: path.clone(), size, state: PreviewState::Loading, editor, editing: false });
        if size > pf::PREVIEW_MAX {
            self.set_preview(Err(format!("{} is too big to preview (over 1 MB). Download it instead.", crate::list_parity::fmt_bytes(size as f64))), cx);
            return;
        }
        if self.demo {
            let r = pf::demo_cat(&path).map(str::to_string).ok_or_else(|| "This looks like a binary file. Download it instead.".to_string());
            self.set_preview(r, cx);
            return;
        }
        let Some(t) = self.target() else { return };
        let task = cx.background_spawn(async move { pf::read_text(&t, &path).map_err(|f| f.message()) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.seq == seq {
                    this.set_preview(r, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn set_preview(&mut self, r: Result<String, String>, cx: &mut Context<Self>) {
        let Some(p) = self.preview.as_mut() else { return };
        // Pick the language from the text too, now that it's here.
        match r {
            Ok(text) => {
                p.editor.set_text(text.clone(), cx);
                p.state = PreviewState::Ready(text);
            }
            Err(e) => p.state = PreviewState::Failed(e),
        }
        cx.notify();
    }

    fn storage(&self, path: &str) -> (Storage, bool) {
        match &self.pod {
            Some(p) => pf::storage_for(p, &self.container, path),
            None => (Storage::Ephemeral, false),
        }
    }

    /// Copy a file or folder into Downloads, with a toast.
    fn download(&mut self, path: String, cx: &mut Context<Self>) {
        let name = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("root").to_string();
        let label = format!("Download {name}");
        if self.demo {
            self.toasts.update(cx, |t, cx| t.success(label, Some("Demo cluster: nothing was copied.".into()), cx));
            return;
        }
        let Some(t) = self.target() else { return };
        let dest = pf::unique_dest(&crate::platform::downloads_dir(), &name);
        let id = self.toasts.update(cx, |ts, cx| ts.start(label, false, cx));
        let task = cx.background_spawn({
            let dest = dest.clone();
            async move { pf::download(&t, &path, &dest) }
        });
        self.finish_copy(id, task, dest, cx);
    }

    /// Stream a tar.gz of a mounted volume into Downloads.
    fn download_volume(&mut self, mount: String, name: String, cx: &mut Context<Self>) {
        let label = format!("Download volume {name}");
        if self.demo {
            self.toasts.update(cx, |t, cx| t.success(label, Some("Demo cluster: nothing was copied.".into()), cx));
            return;
        }
        let Some(t) = self.target() else { return };
        let file = format!("{name}-{}.tar.gz", chrono::Local::now().format("%Y-%m-%d"));
        let dest = pf::unique_dest(&crate::platform::downloads_dir(), &file);
        let id = self.toasts.update(cx, |ts, cx| ts.start(label, false, cx));
        let task = cx.background_spawn({
            let dest = dest.clone();
            async move { pf::archive(&t, &mount, &dest) }
        });
        self.finish_copy(id, task, dest, cx);
    }

    fn finish_copy(&mut self, id: u64, task: gpui::Task<crate::actions::RunResult>, dest: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if r.ok {
                    this.toasts.update(cx, |ts, cx| ts.finish_saved(id, dest, cx));
                } else {
                    let f = Failure::from_output(&r.output);
                    if f.needs_debug() {
                        this.list = List::Failed(f.clone());
                        this.preview = None;
                    }
                    this.toasts.update(cx, |ts, cx| ts.finish(id, Some(f.message()), cx));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Pick a local file and upload it into the current directory.
    fn pick_upload(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Upload".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(p) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let dest = pf::join(&this.path, &name);
                this.upload(p, dest, cx);
            });
        })
        .detach();
    }

    /// Hand a copy into the container to the confirm sheet.
    fn upload(&mut self, local: PathBuf, dest: String, cx: &mut Context<Self>) {
        let Some(key) = self.key.clone() else { return };
        if pf::local_size(&local) > pf::COPY_MAX {
            let label = format!("Upload {}", local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            let id = self.toasts.update(cx, |t, cx| t.start(label, false, cx));
            self.toasts.update(cx, |t, cx| t.finish(id, Some("Files over 2 GB can't be uploaded yet.".into()), cx));
            return;
        }
        let (storage, read_only) = self.storage(&dest);
        let mut notice = storage.upload_notice();
        if read_only && !matches!(storage, Storage::Config { .. }) {
            notice.push_str(" It's mounted read-only, so the copy will likely fail.");
        }
        notice.push_str(" An existing file with the same name is replaced.");
        cx.emit(FilesEvent::Confirm(Action {
            pod: Some(key.1),
            namespace: Some(key.0),
            container: Some(self.container.clone()),
            source: Some(local.to_string_lossy().into_owned()),
            file_path: Some(dest),
            via: self.via.clone(),
            notice: Some(notice),
            ..Action::new("ui:podUpload")
        }));
    }

    /// Save the edited preview back: write it to a temp file and upload that.
    fn save_preview(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &self.preview else { return };
        let text = p.editor.text(cx);
        let path = p.path.clone();
        let name = path.rsplit('/').next().unwrap_or("file");
        let dir = std::env::temp_dir().join(format!("rigel-upload-{}", std::process::id()));
        let local = dir.join(name);
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&local, text)) {
            if let Some(p) = self.preview.as_mut() {
                p.state = PreviewState::Failed(format!("Couldn't stage the file: {e}"));
            }
            cx.notify();
            return;
        }
        self.upload(local, path, cx);
    }

    /// Ask for a busybox container that shares this container's processes.
    fn request_debug(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.key.clone() else { return };
        self.waiting_debug = true;
        cx.emit(FilesEvent::Confirm(Action {
            pod: Some(key.1),
            namespace: Some(key.0),
            container: Some(self.container.clone()),
            name: Some(pf::debug_name(chrono::Utc::now())),
            notice: Some(format!(
                "Adds an ephemeral {} container that shares {}'s processes, so its files can be read through /proc/1/root. Ephemeral containers stay listed on the pod until it's replaced, and need Kubernetes 1.25 or later.",
                pf::DEBUG_IMAGE, self.container
            )),
            ..Action::new("ui:podDebugFiles")
        }));
        cx.notify();
    }

    /// Before drawing: refresh the pod, and switch to a debug container once one runs.
    fn sync(&mut self, store: &Store, cx: &mut Context<Self>) {
        let Some(key) = &self.key else { return };
        self.pod = if self.demo { Some(Arc::new(pf::demo_pod(&self.container))) } else { store.pods.get(key).map(|p| p.raw.clone()) };
        if self.via.is_some() {
            return;
        }
        let failed = matches!(&self.list, List::Failed(f) if f.needs_debug());
        if !(failed || self.waiting_debug) {
            return;
        }
        // Ours first; a debug shell opened from the drawer works too while it runs.
        if let Some(name) = self.pod.as_ref().and_then(|p| pf::running_debug(p, &self.container).or_else(|| crate::pod_shell::running_debug(p, &self.container))) {
            self.via = Some(name);
            self.waiting_debug = false;
            self.reload(cx);
        }
    }

    // ── render ───────────────────────────────────────────────────────────────

    pub fn render_sheet(&mut self, store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let key = self.key.clone()?;
        self.sync(store, cx);
        let gone = self.pod.is_none() && !self.demo;
        let title = format!("{} · {}", key.1, self.container);
        let (dir_storage, _) = self.storage(&self.path);

        let mut actions = div().flex().items_center().gap(px(8.));
        let body: AnyElement = if gone {
            note("circle-alert", t::warn(), "This pod is gone.".into()).into_any_element()
        } else if self.preview.is_some() {
            let (a, b) = self.render_preview(cx);
            actions = actions.child(a);
            b
        } else {
            if let Some(mount) = dir_storage.mount().filter(|_| matches!(dir_storage, Storage::Persistent { .. } | Storage::Scratch { .. })) {
                let name = match &dir_storage {
                    Storage::Persistent { claim, .. } => claim.clone(),
                    _ => format!("{}-{}", key.1, mount.trim_matches('/').replace('/', "-")),
                };
                let mount = mount.to_string();
                actions = actions.child(
                    ui::button("pf-volume", Some("archive"), "Download volume").on_click(cx.listener(move |this, _, _, cx| this.download_volume(mount.clone(), name.clone(), cx))),
                );
            }
            let here = self.path.clone();
            actions = actions
                .child(ui::button("pf-download-dir", Some("download"), "Download folder").on_click(cx.listener(move |this, _, _, cx| this.download(here.clone(), cx))))
                .child(ui::button("pf-upload", Some("upload"), "Upload…").on_click(cx.listener(|this, _, _, cx| this.pick_upload(cx))));
            self.render_browser(&dir_storage, cx)
        };
        actions = actions.child(ui::icon_button("pf-close", "x", 28., t::fg2()).on_click(cx.listener(|this, _, _, cx| this.close(cx))));

        let sub = format!(
            "namespace: {}{}",
            if key.0.is_empty() { "default" } else { &key.0 },
            self.via.as_ref().map(|v| format!(" · through debug container {v}")).unwrap_or_default()
        );
        let card = div()
            .w(px(896.))
            .max_w(relative(0.94))
            .flex()
            .flex_col()
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(t::popover_shadow())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(20.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(icon("folder-open", 18., t::accent()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(mono(15.).truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(sans(11.5).text_color(t::fg3()).child(sub)),
                    )
                    .child(actions),
            )
            .child(div().flex().flex_col().gap(px(10.)).p(px(20.)).child(body))
            .child(
                div()
                    .px(px(20.))
                    .pb(px(14.))
                    .child(sans(11.).text_color(t::fg3()).child("Files are read as the container's user, so some paths may be denied. Copies over 2 GB aren't supported yet.")),
            );
        Some(
            div()
                .id("files-sheet")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(t::black_a(0x99))
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                .child(div().id("files-card").flex().flex_col().max_h(relative(0.92)).occlude().on_click(|_, _, cx| cx.stop_propagation()).child(card))
                .into_any_element(),
        )
    }

    fn render_browser(&mut self, dir_storage: &Storage, cx: &mut Context<Self>) -> AnyElement {
        // Breadcrumb, Up, Refresh, the storage chip and the filter.
        let mut crumbs = div().flex().items_center().flex_wrap().gap(px(2.)).flex_1().min_w(px(0.));
        let all = pf::crumbs(&self.path);
        let last = all.len() - 1;
        for (i, (label, path)) in all.into_iter().enumerate() {
            if i > 1 {
                crumbs = crumbs.child(sans(12.).text_color(t::fg3()).child("/"));
            }
            let current = i == last;
            crumbs = crumbs.child(
                mono(12.5)
                    .id(SharedString::from(format!("pf-crumb-{i}")))
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .text_color(if current { t::fg() } else { t::fg2() })
                    .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(!current, |d| d.cursor_pointer().hover(|s| s.bg(t::hover())).on_click(cx.listener(move |this, _, _, cx| this.go(path.clone(), cx))))
                    .child(label),
            );
        }
        let parent = pf::parent(&self.path);
        let at_root = self.path == "/";
        let chip = (!matches!(dir_storage, Storage::Ephemeral)).then(|| storage_chip(dir_storage));
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(ui::icon_button("pf-up", "arrow-up", 28., if at_root { t::fg3() } else { t::fg2() }).when(!at_root, |d| d.on_click(cx.listener(move |this, _, _, cx| this.go(parent.clone(), cx)))))
            .child(ui::icon_button("pf-refresh", "refresh-cw", 28., t::fg2()).on_click(cx.listener(|this, _, _, cx| this.reload(cx))))
            .child(crumbs)
            .children(chip)
            .child(div().w(px(200.)).child(ui::input_box(&self.filter, false, cx)));

        let content: AnyElement = match &self.list {
            List::Loading => center(sans(13.).text_color(t::fg2()).child("Loading…")),
            List::Failed(f) => self.render_failure(f.clone(), cx),
            List::Ready(entries) => self.render_rows(entries.clone(), dir_storage, cx),
        };
        div().flex().flex_col().gap(px(10.)).child(toolbar).child(content).into_any_element()
    }

    fn render_failure(&mut self, f: Failure, cx: &mut Context<Self>) -> AnyElement {
        let mut box_ = div().flex().flex_col().gap(px(10.)).p(px(16.)).rounded(px(8.4)).border_1().border_color(t::border()).bg(t::sunken());
        box_ = box_.child(note(if f.needs_debug() { "package" } else { "circle-alert" }, if f.needs_debug() { t::warn() } else { t::bad() }, f.message()));
        if f == Failure::NotDir {
            if let Some(path) = self.link_file.clone() {
                box_ = box_.child(sans(12.).text_color(t::fg2()).child("This link points to a file.")).child(
                    div().flex().child(ui::button("pf-open-link", Some("file-text"), "Open file").on_click(cx.listener(move |this, _, window, cx| {
                        this.path = pf::parent(&path);
                        this.preview(path.clone(), 0, window, cx);
                    }))),
                );
            }
        }
        if f.needs_debug() && self.via.is_none() {
            if self.waiting_debug {
                box_ = box_.child(sans(12.).text_color(t::fg2()).child("Waiting for the debug container to start…"));
            } else {
                box_ = box_
                    .child(sans(12.).text_color(t::fg2()).child(format!(
                        "Rigel can add a small {} container next to it that shares its processes, and browse the files through that.",
                        pf::DEBUG_IMAGE
                    )))
                    .child(div().flex().child(ui::button("pf-debug", Some("wrench"), "Browse with a debug container").on_click(cx.listener(|this, _, _, cx| this.request_debug(cx)))));
            }
        }
        box_.into_any_element()
    }

    fn render_rows(&mut self, mut entries: Vec<Entry>, dir_storage: &Storage, cx: &mut Context<Self>) -> AnyElement {
        let q = self.filter.read(cx).text().trim().to_lowercase();
        if !q.is_empty() {
            entries.retain(|e| e.name.to_lowercase().contains(&q));
        }
        let (sort, desc) = (self.sort, self.desc);
        entries.sort_by(|a, b| {
            let dirs = (!a.is_dir()).cmp(&!b.is_dir());
            let by = match sort {
                Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                Sort::Size => a.size.cmp(&b.size),
                Sort::Modified => a.modified.cmp(&b.modified),
            };
            dirs.then(if desc { by.reverse() } else { by })
        });

        let head = |this: &Self, id: &'static str, label: &'static str, s: Sort, w: Option<f32>, cx: &mut Context<Self>| {
            let active = this.sort == s;
            sans(11.)
                .id(id)
                .flex()
                .items_center()
                .gap(px(3.))
                .when_some(w, |d, w| d.w(px(w)).flex_none().justify_end())
                .when(w.is_none(), |d| d.flex_1().min_w(px(0.)))
                .text_color(if active { t::fg() } else { t::fg3() })
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .child(label)
                .when(active, |d| d.child(icon(if this.desc { "chevron-down" } else { "chevron-up" }, 11., t::fg2())))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.sort == s {
                        this.desc = !this.desc;
                    } else {
                        this.sort = s;
                        this.desc = false;
                    }
                    cx.notify();
                }))
        };
        let header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(10.))
            .pb(px(6.))
            .border_b_1()
            .border_color(t::border())
            .child(div().w(px(16.)).flex_none())
            .child(head(self, "pf-sort-name", "Name", Sort::Name, None, cx))
            .child(head(self, "pf-sort-size", "Size", Sort::Size, Some(80.), cx))
            .child(head(self, "pf-sort-mod", "Modified", Sort::Modified, Some(110.), cx))
            .child(sans(11.).w(px(86.)).flex_none().text_color(t::fg3()).font_weight(FontWeight::SEMIBOLD).child("Mode"))
            .child(div().w(px(24.)).flex_none());

        let total = entries.len();
        let mut rows = div().flex().flex_col();
        for (i, e) in entries.into_iter().take(MAX_ROWS).enumerate() {
            let path = pf::join(&self.path, &e.name);
            let (st, _) = self.storage(&path);
            // A badge only where a row is (or sits on) another mount than this folder's.
            let badge = (st.mount() != dir_storage.mount() && !matches!(st, Storage::Ephemeral)).then(|| storage_chip(&st));
            let (glyph, color) = match e.kind {
                Kind::Dir => ("folder", t::accent()),
                Kind::Link => ("link", t::fg2()),
                Kind::File => ("file-text", t::fg2()),
                Kind::Other => ("circle-dot", t::fg3()),
            };
            let opens = matches!(e.kind, Kind::Dir | Kind::Link | Kind::File);
            let (p2, size, kind) = (path.clone(), e.size, e.kind);
            let too_big = e.kind == Kind::File && e.size > pf::COPY_MAX;
            let dl_path = path.clone();
            rows = rows.child(
                div()
                    .id(("pf-row", i))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(10.))
                    .h(px(30.))
                    .rounded(px(5.))
                    .when(opens, |d| d.cursor_pointer().hover(|s| s.bg(t::hover())))
                    .when(opens, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| match kind {
                            Kind::Dir => this.go(p2.clone(), cx),
                            Kind::Link => {
                                this.go(p2.clone(), cx);
                                this.link_file = Some(p2.clone());
                            }
                            _ => this.preview(p2.clone(), size, window, cx),
                        }))
                    })
                    .child(div().w(px(16.)).flex_none().child(icon(glyph, 14., color)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(mono(12.).truncate().text_color(t::fg()).child(e.name.clone()))
                            .children(e.link.clone().map(|l| mono(11.).truncate().text_color(t::fg3()).child(format!("→ {l}"))))
                            .children(badge),
                    )
                    .child(mono(11.5).w(px(80.)).flex_none().flex().justify_end().text_color(t::fg2()).child(if e.kind == Kind::File { crate::list_parity::fmt_bytes(e.size as f64) } else { "—".into() }))
                    .child(mono(11.5).w(px(110.)).flex_none().flex().justify_end().text_color(t::fg2()).child(e.modified.clone()))
                    .child(mono(11.).w(px(86.)).flex_none().text_color(t::fg3()).child(e.mode.clone()))
                    .child(
                        div().w(px(24.)).flex_none().when(e.kind != Kind::Other && !too_big, |d| {
                            d.child(ui::icon_button(("pf-dl", i), "download", 24., t::fg2()).on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.download(dl_path.clone(), cx);
                            })))
                        }),
                    ),
            );
        }
        if total == 0 {
            rows = rows.child(div().py(px(24.)).flex().justify_center().child(sans(12.5).text_color(t::fg3()).child(if q.is_empty() { "This folder is empty." } else { "Nothing matches the filter." })));
        } else if total > MAX_ROWS {
            rows = rows.child(div().py(px(10.)).flex().justify_center().child(sans(12.).text_color(t::fg3()).child(format!("Showing {MAX_ROWS} of {total}. Filter to narrow it down."))));
        }
        div()
            .flex()
            .flex_col()
            .child(header)
            .child(div().id("pf-rows").h(px(440.)).overflow_y_scroll().pt(px(4.)).child(rows))
            .into_any_element()
    }

    /// The preview's header buttons and body.
    fn render_preview(&mut self, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let p = self.preview.as_ref().expect("preview");
        let (storage, read_only) = self.storage(&p.path);
        let on_volume = matches!(storage, Storage::Persistent { .. } | Storage::Scratch { .. } | Storage::Other { .. });
        let ready = matches!(p.state, PreviewState::Ready(_));
        let can_edit = ready && on_volume && !read_only;
        let changed = match &p.state {
            PreviewState::Ready(orig) => p.editing && p.editor.text(cx) != *orig,
            _ => false,
        };
        let path = p.path.clone();
        let mut buttons = div().flex().items_center().gap(px(8.)).child(ui::button("pf-back", Some("arrow-left"), "Back").on_click(cx.listener(|this, _, _, cx| {
            this.preview = None;
            cx.notify();
        })));
        if can_edit && !p.editing {
            buttons = buttons.child(ui::button("pf-edit", Some("square-pen"), "Edit").on_click(cx.listener(|this, _, window, cx| {
                if let Some(p) = this.preview.as_mut() {
                    p.editing = true;
                    p.editor.focus(window, cx);
                }
                cx.notify();
            })));
        }
        if p.editing {
            buttons = buttons.child(
                ui::button("pf-save", Some("upload"), "Save…")
                    .bg(t::accent())
                    .border_color(t::accent())
                    .text_color(t::inverse())
                    .when(!changed, |d| d.opacity(0.5))
                    .when(changed, |d| d.on_click(cx.listener(|this, _, _, cx| this.save_preview(cx)))),
            );
        }
        let dl = path.clone();
        buttons = buttons.child(ui::button("pf-preview-dl", Some("download"), "Download").on_click(cx.listener(move |this, _, _, cx| this.download(dl.clone(), cx))));

        let size = (p.size > 0).then(|| crate::list_parity::fmt_bytes(p.size as f64));
        let info = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(mono(12.5).flex_1().min_w(px(0.)).truncate().text_color(t::fg()).child(path))
            .children(size.map(|s| mono(11.).text_color(t::fg3()).child(s)))
            .children((!matches!(storage, Storage::Ephemeral)).then(|| storage_chip(&storage)))
            .when(!p.editing && ready, |d| {
                d.child(sans(11.).text_color(t::fg3()).child(if can_edit {
                    "Read-only preview. Edit saves back to the volume."
                } else if on_volume || read_only {
                    "Read-only."
                } else {
                    "Read-only: not on a volume, so edits would be lost on restart."
                }))
            });
        let content: AnyElement = match &p.state {
            PreviewState::Loading => center(sans(13.).text_color(t::fg2()).child("Loading…")),
            PreviewState::Failed(e) => note("circle-alert", t::warn(), e.clone()).into_any_element(),
            PreviewState::Ready(_) => div()
                .id("pf-editor")
                .h(px(460.))
                .rounded(px(8.4))
                .border_1()
                .border_color(t::border())
                .overflow_hidden()
                .child(p.editor.view().readonly(!p.editing).h_full())
                .into_any_element(),
        };
        (buttons.into_any_element(), div().flex().flex_col().gap(px(10.)).child(info).child(content).into_any_element())
    }
}

fn center(child: gpui::Div) -> AnyElement {
    div().h(px(200.)).flex().items_center().justify_center().child(child).into_any_element()
}

fn note(glyph: &'static str, color: gpui::Rgba, text: String) -> gpui::Div {
    div().flex().items_start().gap(px(8.)).child(div().mt(px(1.)).child(icon(glyph, 14., color))).child(sans(12.5).flex_1().min_w(px(0.)).text_color(t::fg()).child(text))
}

/// "PVC app-data", "emptyDir", "ConfigMap app-config" as a small chip.
fn storage_chip(s: &Storage) -> gpui::Div {
    let (glyph, color, label) = match s {
        Storage::Persistent { claim, .. } => ("hard-drive", t::ok(), format!("PVC {claim}")),
        Storage::Scratch { .. } => ("hard-drive", t::warn(), "emptyDir".to_string()),
        Storage::Config { source, .. } => ("lock", t::fg2(), source.clone()),
        Storage::Other { kind, .. } => ("hard-drive", t::fg2(), kind.clone()),
        Storage::Ephemeral => ("circle", t::fg3(), "container".to_string()),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .px(px(6.))
        .h(px(18.))
        .rounded(px(4.))
        .border_1()
        .border_color(t::border())
        .child(icon(glyph, 10., color))
        .child(sans(10.5).text_color(t::fg2()).child(label))
}
