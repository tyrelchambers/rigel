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
`--reLive mode talks to the API server directly with [kube-rs](https://kube.rs), using your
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

## What isn't

- **Chat.** The pane is there as a frame only. Streaming markdown, tool-call cards and
  action blocks need a text/markdown stack GPUI doesn't ship with.
- **Any mutation.** No restart, scale, delete, edit, install or port-forward, so no confirm
  sheet either. Apps, Helm, Logs and Settings open a placeholder.
- Right-sizing, Connectivity, onboarding, accounts and billing, auto-update.
- A real text input. Search is type-to-filter with no cursor or selection.
- Packaging as a signed `.app`/`.dmg`. It runs from `cargo run`.

## Layout

```
src/main.rs    window, args, fonts and icons
src/app.rs     the shell, overview, grouped list, drawer, palette and launcher
src/panels.rs  every page: which kinds it watches, how rows group, what each row shows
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

`cargo test` covers object parsing, quantity parsing and the health classification.
