# Rigel

Rigel is a desktop app for running Kubernetes, with an AI assistant that finds and fixes problems. It's built for solo developers and small teams who host their own software. It runs on macOS, Windows and Linux.

[Website](https://rigel.run) · [Download](https://rigel.run/download) · [Docs](https://rigel.run/docs)

![The Overview page with the chat open beside it, explaining a crash loop](apps/marketing/src/assets/shots/overview.webp)

## What it does

- **See what's wrong.** Issues lists what's broken now, most serious first. Checks lists what could cause trouble later, including APIs removed in the next Kubernetes version.
- **Ask about it.** The chat reads logs, events and related resources, then suggests fixes as buttons. You see the exact command and confirm it before anything runs.
- **Install apps.** A catalog of self-hosted apps, such as Sentry, Supabase, Nextcloud and Immich, with guided setup, updates and clean uninstalls. Helm charts, Compose files, plain YAML and GitOps from a GitHub repository work too.
- **See what changed.** The timeline puts rollouts, config edits, restarts and warnings on one time axis.
- **Manage the cluster.** Pages for workloads, networking, certificates, databases, backups, storage, nodes and access, plus logs, a terminal, port-forwarding and a pod file browser.

## The assistant

The assistant is an optional agent that runs in your cluster and keeps working when the app is closed. It opens a case for each problem, looks for the cause, applies a fix and checks that it worked. You can message it on Matrix or Signal.

It has full access to the cluster, including Secrets, and what it reads can be sent to the AI provider you choose. It saves each resource before changing it, so changes can be reverted. Deleting a volume, database, namespace or node always waits for your approval.

See the [assistant guide](https://rigel.run/docs/autonomous-agent) and [`agent/README.md`](agent/README.md).

## Get started

You need:

- `kubectl` and a kubeconfig that can reach your cluster. If you don't have a cluster, Rigel can create a local one with k3d or kind.
- For the AI features, an account with Claude, Codex, Gemini or OpenCode, and that provider's command-line tool. Everything else works without one.

[Download Rigel](https://rigel.run/download), open it and pick a cluster. The [getting started guide](https://rigel.run/docs/getting-started) covers the rest.

There's no Rigel account. The app runs on your computer and connects straight to your cluster.

## Development

The app is written in Rust with [GPUI](https://www.gpui.rs/). With [rustup](https://rustup.rs) installed:

```sh
cd apps/gpui
cargo run --release -- --demo  # a made-up cluster, no kubeconfig needed
cargo run --release            # your current kube context
```

[`apps/gpui/README.md`](apps/gpui/README.md) has the system packages, shortcuts and development setup.

## What's in this repo

| Path | What it is |
| --- | --- |
| `apps/gpui` | The desktop app (Rust) |
| `agent` | The in-cluster assistant (TypeScript) |
| `apps/timeline` | The in-cluster recorder behind the timeline (Rust) |
| `packages/catalog` | The app catalog |
| `apps/marketing` | [rigel.run](https://rigel.run) and the docs (Astro) |
| `apps/web`, `apps/server` | The earlier web version of the app |
| `apps/api` | Accounts and billing service from the earlier version |

The TypeScript packages need Node 22 or newer and pnpm:

```sh
pnpm install
pnpm -r test
pnpm -r typecheck
```

To cut a release, see [RELEASING.md](RELEASING.md).

## License

Rigel is free to use. The source code is not licensed for reuse or redistribution. See [LICENSE](LICENSE).
