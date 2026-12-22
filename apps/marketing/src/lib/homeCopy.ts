// Lists for the homepage. Every claim here is something the app or the
// in-cluster assistant does today.

export const WHY: { icon: string; title: string; text: string }[] = [
  {
    icon: "lucide:receipt",
    title: "Subscriptions add up",
    text: "Error tracking, analytics, docs and password managers mostly charge per seat or by usage. A small project can end up paying for a dozen of them, and the total climbs with every person you add.",
  },
  {
    icon: "lucide:package-open",
    title: "Most have an open-source version",
    text: "Sentry, Plausible, Outline and Vaultwarden all run on your own servers. Kubernetes restarts them when they crash and moves them when a machine goes down.",
  },
  {
    icon: "lucide:wrench",
    title: "Rigel handles the upkeep",
    text: "Install apps from a catalog, see what's failing and why, and let the assistant deal with routine problems. One person can keep a cluster running this way.",
  },
];

/** What you'd otherwise rent, and the catalog app that does it. */
export const RENT: [need: string, app: string][] = [
  ["Error tracking", "Sentry"],
  ["Product analytics", "Plausible"],
  ["Database, auth and storage", "Supabase"],
  ["Automations", "n8n"],
  ["Git hosting", "GitLab or Gitea"],
  ["Build pipelines", "Woodpecker CI"],
  ["Secrets", "Infisical"],
  ["Feature flags", "Unleash"],
  ["Password manager", "Vaultwarden"],
  ["Files and calendar", "Nextcloud"],
  ["Photo backup", "Immich"],
  ["Team wiki", "Outline"],
  ["Blog and newsletter", "Ghost"],
  ["CRM", "Twenty"],
  ["Design files", "Penpot"],
  ["Support inbox", "Zammad"],
];

export const WATCHES: { icon: string; name: string; checks: string }[] = [
  { icon: "lucide:box", name: "Pods", checks: "Crash loops, OOM kills, stuck pending" },
  { icon: "lucide:server", name: "Nodes", checks: "NotReady, memory and disk pressure" },
  { icon: "lucide:database", name: "Postgres", checks: "No ready primary, missing replicas" },
  { icon: "lucide:shield-check", name: "Certificates", checks: "Not issued, or expiring soon" },
  { icon: "lucide:calendar-clock", name: "Jobs", checks: "Failed runs and CronJobs" },
  { icon: "lucide:ship-wheel", name: "Helm releases", checks: "Failed, or stuck mid-upgrade" },
  { icon: "lucide:scroll-text", name: "Logs", checks: "Panics, stack traces, repeated errors" },
  { icon: "lucide:bell-ring", name: "Alerts", checks: "Anything Alertmanager sends it" },
];

export const NIGHT: { time: string; what: string; more: string; code?: string }[] = [
  { time: "03:12", what: "billing-worker is OOMKilled", more: "Third restart in ten minutes. The container hits its 512Mi limit every time." },
  { time: "03:13", what: "The assistant opens a case", more: "It reads the logs, the events, the pod's memory use and the last rollout." },
  { time: "03:15", what: "It raises the memory limit", more: "The current manifest is saved first, so the change can be reverted.", code: "kubectl set resources deploy/billing-worker \\\n  -n prod --limits=memory=1Gi" },
  { time: "03:19", what: "It closes the case", more: "The pod is ready and hasn't restarted since the change." },
  { time: "03:20", what: "You get a summary", more: "A message on Matrix or Signal with the cause, the change and how to undo it." },
];

export const ASKS: { icon: string; text: string }[] = [
  { icon: "lucide:activity", text: "Why did checkout go down last night?" },
  { icon: "lucide:memory-stick", text: "What's using all the memory on node-2?" },
  { icon: "lucide:circle-arrow-up", text: "Is it safe to update Postgres?" },
  { icon: "lucide:globe", text: "Put this app on its own subdomain" },
];

export const TOOLS: { icon: string; title: string; text: string }[] = [
  { icon: "lucide:route", title: "Connectivity", text: "Trace a request from the hostname through the ingress and service to the pods behind it, and see where it stops." },
  { icon: "lucide:scaling", title: "Right-sizing", text: "Compare each workload's requests and limits with 30 days of real usage, and apply the suggested values." },
  { icon: "lucide:archive", title: "Backups", text: "Postgres backups and volume snapshots in one list, with failed runs at the top." },
  { icon: "lucide:undo-2", title: "Recent changes", text: "Everything you installed or applied through Rigel in the past 14 days, with an undo for each one." },
  { icon: "lucide:key-round", title: "Access", text: "See what every user and service account can do, and which ones have more access than they need." },
  { icon: "lucide:git-branch", title: "GitOps", text: "Point Rigel at a GitHub repository and folder, review the diff, and sync." },
];

export const COMPARE: { row: string; hand: string; rented: string; rigel: string }[] = [
  { row: "Cost", hand: "Servers", rented: "Per seat or by usage, for each tool", rigel: "Servers and your AI account. Rigel is free in beta" },
  { row: "When something breaks", hand: "You debug it", rented: "The vendor fixes it", rigel: "The assistant fixes routine failures and asks about the rest" },
  { row: "Skills you need", hand: "kubectl, Helm and YAML", rented: "None", rigel: "Kubernetes basics help. The rest is explained as you go" },
  { row: "Where your data is", hand: "Your servers", rented: "The vendor's servers", rigel: "Your servers" },
  { row: "If you leave", hand: "Nothing to migrate", rented: "Export and migrate", rigel: "Nothing to migrate. Your apps keep running" },
];

export const FAQ: [q: string, a: string][] = [
  ["Do I need to know Kubernetes?", "The basics help, but you don't need to be fluent. Rigel explains problems in plain English and shows the command behind every action, so you can check what it's doing."],
  ["Can I use it if I don't have a cluster yet?", "Yes. Rigel can create a local k3d or kind cluster on your computer. You can also connect EKS, GKE, AKS or DigitalOcean, or import a kubeconfig from a server you set up yourself."],
  ["Which AI models does it work with?", "Claude, Codex, Gemini and OpenCode, using your own account. You pay the provider directly. Everything outside the assistant works without AI."],
  ["What stops the AI from breaking something?", "In the app's chat, nothing runs until you confirm the command. The in-cluster assistant can act on its own, so it saves each manifest before changing it, and it needs your approval to delete a volume, database, namespace or node."],
  ["Does my data go through your servers?", "No. The app runs on your computer and connects straight to your cluster, with no Rigel account. When you use the AI, the context it reads is sent to the provider you chose."],
  ["How much does it cost?", "Rigel is free while it's in beta. You pay for your own servers and AI account."],
];
