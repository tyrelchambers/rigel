// Lists for the homepage. Every claim here is something the app or the
// in-cluster assistant does today.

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

export const NIGHT: [time: string, what: string, more: string][] = [
  ["3:12", "Your billing worker runs out of memory", "It restarts, runs out again, and invoices stop going out."],
  ["3:13", "The assistant opens a case", "It reads the logs, the events and the memory graph, and checks what changed this week."],
  ["3:15", "It makes one change", "It saves the current settings, raises the memory limit, and waits to see if that holds."],
  ["3:19", "It checks its own work", "The worker is steady and the queue is moving again, so the case gets closed."],
  ["8:30", "You read about it over coffee", "One message says what broke, why, and what it did. If you disagree, the old settings are a click away."],
];

export const WATCHES = [
  "Apps that crash, or never start",
  "Machines that drop out or fill up",
  "Databases that lose their primary",
  "Certificates about to expire",
  "Scheduled jobs that fail",
  "Helm installs that get stuck",
  "Errors that keep repeating in the logs",
  "Alerts from Prometheus, if you run it",
];

export const INSTALL: [title: string, text: string][] = [
  ["It checks the fit first", "Sentry wants 8 GB of memory. A password manager wants almost none. You see which of your machines has room before you install."],
  ["Bring your Compose file", "Already running things with Docker Compose? Paste the file in and Rigel turns it into Kubernetes, and explains what it changed."],
  ["Updates come with notes", "Rigel spots new versions and shows you the release notes, so you know what you're getting before you press the button."],
  ["Uninstall means gone", "It finds everything an app left behind, shows you the list, and removes what you agree to."],
];

export const PROBLEMS: [question: string, answer: string][] = [
  ["Why can't anyone reach my site?", "Follow the request from the domain, through the router and the service, to the app that should answer. You see where it stops."],
  ["Am I paying for servers I don't need?", "Rigel compares what each app asks for with what it used over the last 30 days, then suggests a size that fits."],
  ["Did last night's backup run?", "Database backups and volume snapshots sit in one list, with the failed ones at the top."],
  ["What did I change last week?", "Everything you installed or applied in the past 14 days is listed, and you can undo any of it."],
  ["Who can touch what?", "See every account's access in plain terms, with the ones that can do too much called out."],
  ["Can I deploy straight from GitHub?", "Point Rigel at a repository and a folder. It shows you what would change, and you press sync."],
];

export const COMPARE: { row: string; hand: string; rented: string; rigel: string }[] = [
  { row: "What you pay for", hand: "Servers, and your weekends", rented: "Every seat, service and gigabyte", rigel: "Servers. Rigel is free while in beta" },
  { row: "Who's up at 3am", hand: "You", rented: "Them, for their part of it", rigel: "The assistant. It wakes you if it has to" },
  { row: "What you need to know", hand: "YAML, kubectl and Helm", rented: "A different dashboard for each one", rigel: "What you want, in plain English" },
  { row: "Where your data lives", hand: "Your servers", rented: "Theirs", rigel: "Your servers" },
  { row: "If you stop using it", hand: "Nothing changes", rented: "You migrate everything", rigel: "Your apps keep running. It's all plain Kubernetes" },
];

export const FAQ: [q: string, a: string][] = [
  ["Do I need to know Kubernetes?", "No, though you'll pick some up. Rigel explains problems in plain English and shows the exact command behind every button, so you learn as you go and never have to take its word for it."],
  ["I don't have a cluster yet. Where do I start?", "Rigel can create one on your own computer so you can try things out. When you want something permanent, connect a managed cluster from AWS, Google Cloud, Azure or DigitalOcean, or import the config from a server you set up yourself."],
  ["Which AI does it use?", "Claude, Codex, Gemini or OpenCode, with your own account, so you pay the provider directly and we never sit in between. Everything that isn't the assistant works without any AI at all."],
  ["What if the AI gets it wrong?", "In the app's chat, nothing runs until you press the button and confirm the command. The assistant in your cluster does act on its own, so it saves a copy of whatever it's about to change, and it can't delete a volume, a database, a namespace or a machine unless you say yes."],
  ["Does my data go through you?", "No. The app runs on your computer and talks straight to your cluster. There's no Rigel server and no account to create. When you use the AI, what it reads goes to the provider you chose."],
  ["What does it cost?", "Nothing while it's in beta. You pay for your own servers and your own AI account."],
];
