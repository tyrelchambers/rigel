# Rigel on GPUI (prototype)

A prototype of Rigel's main screens built with [GPUI](https://www.gpui.rs/), the Rust UI
framework that Zed uses. The point is to feel what Rigel would be like as a native,
GPU-rendered app. This is not a replacement for the Electron app, which is untouched.

![Deployments](screenshots/deployments.png)

![Pods with the detail drawer](screenshots/pods-drawer.png)

## Run it on your Mac

You need Xcode's command line tools and `rustup`:

```sh
xcode-select --install          # skip if already installed
curl https://sh.rustup.rs -sSf | sh
```

Then, from the repo root:

```sh
cd apps/gpui
cargo run --release -- --demo        # fake 5,000-pod cluster with constant churn
cargo run --release                  # your current kubectl context, live
cargo run --release -- --context my-cluster
cargo run --release -- --demo --pods 20000   # stress it
```

The first build downloads Rust 1.100 (pinned in `rust-toolchain.toml`; GPUI 0.3 needs it)
and compiles GPUI. Expect a few minutes for that, then seconds after. Always use
`--release` for real use.

### Hot reload while developing

GPUI 0.3 can patch view `render` code into a running debug build, keeping app state.
It uses Dioxus's `dx` CLI, which must match GPUI's `subsecond` version (0.7.10):

```sh
scripts/dev.sh --demo   # installs dioxus-cli 0.7.10 on first run, then runs `dx serve --hot-patch`
```

Edits inside `render` functions apply on save. Changes to struct fields, new
dependencies or `main` still need a restart.

Live mode talks to the API server directly with [kube-rs](https://kube.rs), using your
kubeconfig, including exec auth plugins and `HTTPS_PROXY`. It's one process: no `kubectl`
subprocesses. Each page starts the watches it needs the first time you open it. CPU and
memory come from `metrics.k8s.io` when metrics-server is installed, and it keeps retrying
if metrics-server is still warming up.

## Keys

| Key | Does |
| --- | --- |
| `ctrl-k` / `cmd-k` | Command palette: jump to any page, deployment, pod, node or service |
| `/` | Search the current list (type, `enter` to finish, `esc` to clear) |
| `j` / `k` or arrows | Move in the list |
| `enter` | Open the detail drawer |
| `l` | Tail the selected pod's logs |
| `esc` | Close the drawer or menu, or clear the search |
| `ctrl-j` | Show or hide the assistant pane |
| `ctrl-[` / `ctrl-]` | Back and forward |
| `1` to `5` | Overview, Deployments, Pods, Nodes, Events |
| `cmd-q` | Quit |

The grid button at the bottom of the rail opens the page launcher, like the Electron app.

## What's ported

- **Shell**, laid out like Rigel: 42px top bar with back/forward, namespace picker,
  issues badge and search; the cluster rail with the page launcher; the assistant pane
  frame; the status bar with keyboard hints. Manrope, Geist and Lucide icons are bundled.
- **One grouped list for every page**, matching the web app: title, count, search, group
  and sort controls, filter tabs with counts, collapsible group cards, coloured status
  dots and sub-lines. It's virtualised, so 20,000 pods scroll like 20.
- **Pages**: Overview, Issues, Workloads (StatefulSets, DaemonSets, Jobs, CronJobs),
  Deployments, Pods (with live CPU sparklines), Services, Ingresses, ConfigMaps, Secrets
  (key names only), Storage (claims, volumes, classes), Namespaces, Access (who is bound
  to what), Nodes, Events, Certificates (cert-manager) and Databases (CloudNativePG plus
  Postgres/Redis/MySQL workloads).
- **Detail drawer** for any row: containers, links to the deployment and node, labels,
  annotations and the raw object, and a **live log tail** for pods (capped at 100k lines,
  follows until you scroll up).
- **Actions** (`src/actions.rs`). Every action-block kind from `apps/CONTRACTS.md` maps to
  the same kubectl argv as `apps/server/src/actions.ts`. Each one opens a confirm sheet
  that shows the exact command, with `--context`, before it runs; deletes and drains are
  red and need a click (Enter won't run them). Drawer buttons: Restart, Scale, Roll back,
  Pause/Resume on deployments; Delete on pods; Cordon/Uncordon and Drain on nodes.
  `actions::extract_blocks` parses ```action blocks for the chat pane.
- **Text input** for list search and the command palette, with cursor, selection and
  clipboard.

## What isn't

- **Chat.** The pane is there as a frame only. Streaming markdown, tool-call cards and
  action blocks need a text/markdown stack GPUI doesn't ship with.
- Installs, Apply YAML, port-forward, terminal and purge. Apps, Helm, Logs and Settings
  open a placeholder.
- Right-sizing, Connectivity, onboarding, accounts and billing, auto-update.
- Packaging as a signed `.app`/`.dmg`. It runs from `cargo run`.

## Layout

```
src/main.rs    window, args, fonts and icons
src/app.rs     the shell, overview, grouped list, drawer, palette and launcher
src/panels.rs  every page: which kinds it watches, how rows group, what each row shows
src/actions.rs action blocks, kubectl argv, the confirm sheet and running it
src/input.rs   single-line text input (adapted from GPUI's input example)
src/ui.rs      icons, pills, buttons, selects, sparklines
src/model.rs   typed Pod / Deployment / Node / Event
src/store.rs   the in-memory cache and deployment health rules
src/source.rs  kube-rs watches, metrics, log streams, and the demo generator
src/kinds.rs   every resource kind the prototype can watch
src/theme.rs   Rigel's midnight palette and bundled fonts
```

enerator
src/theme.rs   Rigel's midnight palette tokens
```

## Times on screen

Anything that shows an age, an elapsed time or a countdown has to keep moving on its own. Pages only redraw when something changes, or when the mouse moves over them, so a label that nothing redraws looks frozen.

The app has one clock (`app.rs`). It redraws every second while something on screen is counted in seconds, and every ten seconds otherwise. Format times with the shared helpers (`model::age`, `ui::ago`, `ui::ago_words`, `list_parity::strict_rel`), which tell it. If you write a seconds label by hand, call `model::counts_seconds` where you draw it. Don't add a timer per widget. The exception is a `.cached()` view (the chat pane, the terminal): it doesn't redraw with the page, so it needs its own.

`cargo test` covers object parsing, quantity parsing and the health classification.
