# Rigel on GPUI (prototype)

A prototype of Rigel's main screens built with [GPUI](https://www.gpui.rs/), the Rust UI
framework that Zed uses. The point is to feel what Rigel would be like as a native,
GPU-rendered app. This is not a replacement for the Electron app, which is untouched.

![Deployments](screenshots/deployments.png)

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
`--release` to judge speed: debug builds are not representative.

Live mode shells out to `kubectl`, the same way the Electron app's server does, so it
uses your kubeconfig and whatever auth plugins you already have. CPU columns fill in
if metrics-server is installed (`kubectl top`).

## Keys

| Key | Does |
| --- | --- |
| `1` to `5` | Overview, Deployments, Pods, Nodes, Events |
| `/` or `cmd-f` | Search (type, `enter` to finish, `esc` to cancel) |
| `j` / `k` or arrows | Move in the pod list |
| `enter` | Open the pod drawer |
| `l` | Tail the selected pod's logs |
| `esc` | Close the drawer, or clear the search |
| `cmd-q` | Quit |

## What's ported

- **Shell**: sidebar nav with counts, namespace scoping, search, status bar.
- **Overview**: node, pod, deployment and warning totals, needs-attention list, recent warnings.
- **Deployments**: the health-grouped redesign (needs attention, rolling out, paused or
  at 0, healthy) with filter chips and a detail drawer listing its pods.
- **Pods**: a virtualised table (only visible rows are built, so 20k pods scroll like
  20), live CPU sparklines, sort by CPU, restarts or age, keyboard navigation, a detail
  drawer with containers, and a **live log tail** (`kubectl logs -f`, capped at 100k lines,
  follows until you scroll up).
- **Nodes**: readiness, pressure, cordoned, pods per node, CPU used against allocatable.
- **Events**: virtualised, newest first, warnings-only toggle.
- **Data**: one LIST then `--watch-only` stream per kind, exactly like
  `apps/server/src/watchManager.ts`, with backoff on failure. Updates are batched and
  applied once per wake on the main thread; the status bar shows how long each batch took.

## What isn't

- **The Ask Rigel chat pane.** The biggest gap. Streaming markdown, tool-call cards and
  action blocks need a text/markdown stack GPUI doesn't ship with.
- **Any mutation.** No restart, scale, delete, edit or port-forward, so no confirm sheet either.
  The prototype is read-only on purpose.
- The other ~25 panels (Services, Ingresses, Secrets, Storage, RBAC, Helm, Apps, Assistant,
  Settings and so on), the cluster rail, onboarding, accounts and billing, auto-update.
- A real text input. Search is a minimal type-to-filter box with no cursor or selection.
- Bundled fonts and icons. It uses the system font and Menlo instead of Manrope and Geist.
- Packaging as a signed `.app`/`.dmg`. It runs from `cargo run`.

## Layout

```
src/main.rs    window, args, quit binding
src/app.rs     the root view and every panel
src/model.rs   Pod / Deployment / Node / Event parsed from kubectl JSON
src/store.rs   the in-memory cache and deployment health rules
src/source.rs  kubectl watchers, metrics, log tails, and the demo generator
src/theme.rs   Rigel's midnight palette tokens
```

`cargo test` covers the watch-stream parser and the health classification.
