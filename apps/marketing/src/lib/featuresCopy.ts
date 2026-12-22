// The features page, section by section. Every line describes something the app
// or the in-cluster assistant does today (apps/gpui, agent).

export interface Feature {
  id: string;
  /** Its name in the side index. */
  nav: string;
  title: string;
  intro: string;
  /** Screenshot in assets/shots, with its description. */
  shot?: [file: string, alt: string];
  facts: [name: string, text: string][];
}

export const FEATURES: Feature[] = [
  {
    id: "assistant",
    nav: "Assistant",
    title: "Assistant",
    intro:
      "An AI agent that runs in your cluster and keeps working when the app is closed. It opens a case for each problem it finds, looks for the cause and applies a fix.",
    shot: ["cases", "The Assistant page: two cases waiting for an answer and two being worked on"],
    facts: [
      ["What it detects", "Crash loops, OOM kills, stuck pods, unhealthy nodes, failed jobs, expiring certificates, broken Helm releases, repeated errors in logs, and alerts from Alertmanager."],
      ["When it asks first", "Before deleting a volume, database, namespace, node or custom resource definition, and whenever it isn't sure of a fix."],
      ["Snapshots", "It saves the current manifest before each change, so you can revert it."],
      ["Messaging", "Talk to it on Matrix or Signal. It messages you when a case needs an answer."],
      ["Memory", "It remembers what it learns about your cluster. You can read its notes in the app."],
      ["Activity log", "Every action it has taken, with the reason and the result."],
    ],
  },
  {
    id: "autofix",
    nav: "Code fixes",
    title: "Code fixes",
    intro:
      "When an error comes from your own code, the assistant can fix it there. It clones the repository, finds the bug and opens a pull request on GitHub.",
    shot: ["autofix", "Auto-fix settings listing apps and the repository each one is built from"],
    facts: [
      ["Repository matching", "Rigel suggests the repository for each app from its image. You confirm them, and can turn any app off."],
      ["Tests", "It runs the project's tests where it can. This works for Node projects today."],
      ["Review", "It never merges. If it isn't confident in a fix, it reports what it found and opens nothing."],
    ],
  },
  {
    id: "chat",
    nav: "Chat",
    title: "Chat",
    intro:
      "Ask about anything in the cluster from a panel beside your work. Rigel reads the logs, events and related resources before it answers.",
    shot: ["overview", "The Overview page with the chat open beside it, explaining a crash loop"],
    facts: [
      ["Fixes as buttons", "Each suggested fix is a button. Click it to see the exact command, then confirm to run it."],
      ["Mention a resource", "Type @ to attach a pod, deployment or service to your question."],
      ["Watches", "Ask it to keep an eye on something, like a rollout, and it checks back and tells you how it went."],
      ["Choice of model", "Claude, Codex, Gemini or OpenCode, with your own account."],
    ],
  },
  {
    id: "issues",
    nav: "Issues and checks",
    title: "Issues and checks",
    intro:
      "Issues lists what's broken now, most serious first. Checks lists what could cause trouble later.",
    shot: ["issues", "The Issues page listing crash loops, failed image pulls and node problems by severity"],
    facts: [
      ["Diagnose", "Send any issue to the chat with its context attached."],
      ["Upgrade impact", "Pick a Kubernetes version to see which workloads and Helm releases use APIs it removes."],
      ["Best practices", "Rules for security, reliability and efficiency, such as containers running as root or missing memory limits."],
      ["Snooze and mute", "Hide an issue for an hour, a day or for good. Mutes are saved in the cluster."],
    ],
  },
  {
    id: "alerts",
    nav: "Alerts",
    title: "Alerts and digests",
    intro:
      "Get a message when something you care about goes wrong. The assistant does the checking, so you don't need Prometheus or Alertmanager.",
    facts: [
      ["Conditions", "Crash loops, OOM kills, restarts, pods stuck pending, degraded deployments, nodes not ready, and node CPU or memory above a limit."],
      ["Scope", "The whole cluster, a namespace, a workload, a pod, a database or a node."],
      ["Channels", "Signal, Matrix, Discord, Slack or a webhook."],
      ["Digests", "A summary of the cluster sent on a schedule you set."],
    ],
  },
  {
    id: "timeline",
    nav: "Timeline",
    title: "Timeline",
    intro:
      "A record of what changed in the cluster and when. A small recorder runs in the cluster, so it keeps going while the app is closed.",
    shot: ["timeline", "The Timeline page: deployments, pods and config changes on a shared time axis"],
    facts: [
      ["One time axis", "Rollouts, restarts, config edits, warnings and deletions line up, so you can see what came just before a failure."],
      ["Zoom", "Drag the handles on the activity chart to narrow the view to a shorter window."],
      ["Compare", "Diff a resource with its previous revision, another copy, or the version in Git."],
    ],
  },
  {
    id: "apps",
    nav: "App catalog",
    title: "App catalog",
    intro:
      "Self-hosted apps you can install from a form, including Sentry, Supabase, Nextcloud and Immich.",
    shot: ["apps", "The app catalog, with apps grouped by category"],
    facts: [
      ["Setup", "Choose a namespace, hostname and storage. Defaults are filled in, and you see the manifests before they're applied."],
      ["Capacity check", "Rigel compares what the app needs with what your nodes have free."],
      ["Updates", "It checks for new versions and shows the release notes for the ones in between."],
      ["Uninstall", "It lists everything that belongs to the app and lets you keep what you want, such as the data volume."],
    ],
  },
  {
    id: "deploy",
    nav: "Helm and GitOps",
    title: "Helm, GitOps and YAML",
    intro: "Other ways to get your own software onto the cluster.",
    shot: ["helm", "Installing a Helm chart with a guided form"],
    facts: [
      ["Helm", "Add repositories or search Artifact Hub, then fill in a chart's values as a form. Manage the releases you already have."],
      ["GitOps", "Connect a GitHub repository, choose a branch and folders, review the diff and sync."],
      ["Docker Compose", "Convert a Compose file to Kubernetes manifests, with notes on anything that needs a decision."],
      ["YAML", "Paste or edit a manifest and apply it. Undo removes what an apply created, for up to 14 days."],
      ["Add-ons", "Install Metrics Server, cert-manager, ingress-nginx and Descheduler."],
      ["Export", "Turn a running workload into clean manifests you can commit to a repository."],
    ],
  },
  {
    id: "workloads",
    nav: "Workloads",
    title: "Workloads",
    intro: "The everyday kubectl commands, as pages and buttons.",
    facts: [
      ["Deployments", "Scale, restart, pause, roll back, and edit images, environment variables and resource limits."],
      ["Port-forward", "Forward a service or pod to your computer, and see every forward you have open."],
      ["CronJobs", "Suspend and resume schedules."],
      ["Debug containers", "Attach one to a pod whose image has no shell."],
    ],
  },
  {
    id: "network",
    nav: "Connectivity",
    title: "Connectivity and certificates",
    intro: "Follow a request from its hostname to the pods that answer it.",
    shot: ["connectivity", "The Connectivity page, with three broken services listed above the working ones"],
    facts: [
      ["What's broken", "Services with no matching pods and hosts with nothing behind them are listed first."],
      ["Ingresses", "Hosts, paths and TLS for each one, with an editor."],
      ["Certificates", "cert-manager certificates sorted by expiry, with the orders and challenges behind them."],
    ],
  },
  {
    id: "data",
    nav: "Databases and storage",
    title: "Databases, backups and storage",
    intro: "Rigel finds the databases running in your cluster and shows whether they're healthy and backed up.",
    facts: [
      ["Databases", "CloudNativePG clusters, plus MySQL, MongoDB, Redis, ClickHouse and others it recognises by image."],
      ["Connect", "Show the login, copy the connection string or forward a port."],
      ["Postgres operations", "Back up now, switch the primary, or hibernate a CloudNativePG cluster."],
      ["Backups", "Postgres backups and volume snapshots in one list, with failures first."],
      ["Volumes", "How full each claim is and what uses it."],
      ["Config and secrets", "Edit ConfigMaps and Secrets, and see which workloads read them."],
    ],
  },
  {
    id: "capacity",
    nav: "Nodes and right-sizing",
    title: "Nodes and right-sizing",
    intro: "See how full each machine is, and which workloads ask for more than they use.",
    shot: ["nodes", "The Nodes page showing processor and memory use on every machine"],
    facts: [
      ["Node actions", "Cordon, drain, or open a shell on a node."],
      ["Right-sizing", "Suggested CPU and memory values from 30 days of usage. It reads Prometheus or VictoriaMetrics, and can install one for you."],
    ],
  },
  {
    id: "access",
    nav: "Access and clusters",
    title: "Access and clusters",
    intro: "Rigel uses your kubeconfig, so it can only do what your account is allowed to do.",
    facts: [
      ["Who has access", "What each user, group and service account can do, sorted by how much power they have."],
      ["Roles", "Create roles and bindings, and check whether an account can perform an action."],
      ["Several clusters", "Switch between them from the sidebar. Connect EKS, GKE, AKS or DigitalOcean, or import a kubeconfig."],
      ["Local clusters", "Create a k3d or kind cluster for testing."],
      ["Namespaces", "Filter the whole app to one namespace."],
      ["Keyboard", "A command palette and shortcuts you can change."],
    ],
  },
];
