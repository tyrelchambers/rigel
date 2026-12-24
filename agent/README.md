# Rigel Assistant — the operator inside your cluster

An agent that runs **inside** your Kubernetes cluster. It watches for trouble,
works out what is wrong and fixes it, and you can message it to check or change
anything. It has full access; its limits are its own judgment and a small fixed
floor that no setting changes.

It authenticates with your **Claude subscription** (no API key): `claude -p`
driven by a `CLAUDE_CODE_OAUTH_TOKEN` minted with `claude setup-token`.

## How it works

```
Detectors (free kubectl/helm, Alertmanager webhook)
   └─ group into cases (one per problem, one resumed model session each)
        └─ case turn: investigate, act, then report / ask / schedule a follow-up
Chat (Signal, Matrix, the app) ── its own fast loop, same tools and rules
```

- **Cases** replace the old one-shot fix menu. A case stays open until its signs
  have been gone for a few minutes, and carries its own investigation between turns.
- **The fixed floor** (`src/operatorPolicy.ts`, enforced by a hook on every
  command for every provider): deleting a PVC, PV, namespace, CRD, node or
  database cluster, bulk or file-driven deletes, changes to the assistant's own
  objects and SQL drops always wait for your yes. Everything else it decides.
- **Snapshot before change:** every mutating command snapshots its target first
  and is journalled, so changes show up in the activity feed and can be undone.
- **Loop guard and circuit breaker:** the same change repeated on one object is
  stopped, and the model-free known fixes stay under the breaker.
- **Memory:** notes under `RIGEL_WORKDIR/memory` and model sessions live on the
  data volume, so it remembers the cluster across restarts.
- **API** (port 8080, token in the `rigel-assistant-api` Secret): `/v1/chat`,
  `/v1/overview`, `/v1/memory`, and `/v1/alertmanager` for an Alertmanager
  webhook receiver. The app reaches it through the API server's Service proxy.
- Still always on: the **kill-switch** (`assistant-config`), the **spend cap**
  and **fail-closed** on any model or exec error.

Because it can read everything, what it reads (Secrets included) can reach the
model provider you configure.

State is written to the `assistant-state` ConfigMap (cases, audit timeline,
queued fix pull requests) and backups to `assistant-backups`, both read by Rigel.

## When it messages you

- **Straight away, at any hour:** something people use is down, data is at risk, or one of your alert rules fired.
- **Straight away, outside quiet hours:** a question that would cost something to leave until morning.
- **In the daily brief:** everything else worth knowing. It goes out when quiet hours end, and only if there is something to say.
- **Not at all:** anything that fixed itself. It stays in the app.

A problem that comes back within a week continues its earlier case, and a question stays open until you answer it or the problem has been gone for two days. Ask "why?" for the full findings behind any message.

Set quiet hours with `window` (`"22:00-07:00"`) and your timezone with `timezone` (`"America/Toronto"`) in `assistant-config`. Without `timezone`, it uses the one from a scheduled digest, or UTC.

## Texting the assistant

A configured channel (Signal `signalApiUrl`+`signalNumber`, or Matrix
`homeserverUrl`+`accessToken`+`roomId`) is conversational by default — there is
no two-way toggle. Only senders on the allowlist (`signalRecipients` / Matrix
`allowedSenders`, your own linked number/id by default) are answered; every
other sender is dropped silently.

```
inbound msg → authorize (allowlist) → de-dupe → route:
   free text   → agentic turn (claude -p, real kubectl/helm Bash tool),
                 threaded per sender, progress lines as it works → reply
   "status"    → health / spend / queue summary
   "queue"     → list fixes awaiting approval/confirmation
   "approve N" / "yes" → run queued item #N (defaults to the newest) through
                 the SAME guardrails as the loop
   "help"      → command list
```

The assistant is a full agent at parity with the in-app Rigel Assistant: it
investigates freely with any read command, and **just runs reversible changes
directly** (restart, scale, rollback, apply, edit, set, cordon, uncordon, label,
helm upgrade) — no confirmation needed, you texted it to act. A **destructive**
change (delete, drain, helm uninstall, anything irreversible) is never run
directly: the assistant states what it would do and queues it, and you reply
`yes` (or `approve N`) to run it.

What it's actually allowed to do is set by RBAC, not the model or the chat
flow — **the `rigel-assistant` ClusterRole is the assistant's real ceiling**. A
verb that isn't granted there is refused by the API server (403) regardless of
what gets confirmed over chat. The default posture is read + reversible,
CLUSTER-WIDE: broad reads (secrets omitted), create/update/patch (no delete) on
workloads/config/networking, node cordon/uncordon, and pod deletion (a
crashlooping managed pod just respawns — the autonomous loop uses this
directly; chat still confirms it). Every OTHER dangerous grant (deleting
workloads/services/config/PVCs, pod `eviction`/drain, `pods/exec`, Secrets) is
off by default, so destructive is hard-blocked out of the box even with a
confirmed "yes".

**The ClusterRole is rendered from a stored RBAC policy — that policy is the
source of truth, not the manifest file.** Edit it in Rigel under **Assistant →
Permissions** (capability toggles: exec/shell into pods, delete workloads, drain
nodes, manage secrets, plus a per-resource/verb matrix). The policy is persisted
to the `assistant-config` ConfigMap (`rbacPolicy` key) and applied to the live
ClusterRole. It **survives reinstall** (install re-renders from the stored
policy) and **self-heals** (the server re-asserts it on start and on an interval,
so an out-of-band `kubectl` edit reverts). `manifests/rbac.yaml` is a generated
snapshot of the *default* policy for a first manual `kubectl apply` — editing it
by hand has no lasting effect and a guard test keeps it in sync with `rbac()`.
To narrow scope below cluster-wide, replace the ClusterRole/binding with
namespaced Role/RoleBinding pairs (not yet a Permissions-tab option).

The **kill-switch** (`assistant-config`'s `enabled` field) is the master off —
flipping it pauses the autonomous loop and the entire inbound block alike, so
while paused the assistant answers nothing, not even read-only questions.
Soft, operator-editable guardrails (tone, "never echo Secrets", "smallest fix
first") live in `agent/CLAUDE.md`, mounted into the pod — edit and redeploy to
change how the assistant behaves; it's a request, not an enforcement boundary
(RBAC is the enforcement boundary).

Design notes:
- Chat runs on its own loop beside the incident loop (`pollInbound`, every 2s):
  a message is picked up within seconds whatever the loop is doing, one thread's
  turns run in order and different threads side by side. While a turn runs the
  typing indicator stays up and anything the model writes before its answer is
  sent as it appears (`claude --output-format stream-json`), so a long
  investigation is never silent. A turn may run up to 15 minutes.
- Chat uses the supervisor's (stronger) model selection, falling back to the
  worker's when that provider has no credential.
- Replies thread via the CLI's own session (`--resume`): per sender on Signal
  (idle reset after a day), per room on Matrix. The last few exchanges of each
  thread are also kept in the state ConfigMap (`threadHistory`), and a fresh
  session is primed with them, so a pod restart or an idle reset does not lose
  the conversation. `/reset` starts a clean thread.
- A confirmed change may carry several ```action blocks; they run in order and
  stop at the first failure.
- The image carries `helm`, `curl`, `dig`/`nslookup` and `openssl` beside
  `kubectl`, so the assistant can inspect releases and test endpoints, DNS and
  certificates from inside the cluster.
- Chat spends against the same monthly cap; at the cap, inbound replies say so
  instead of investigating.
- The pure routing/parsing/auth/chunking logic lives in `signalInbound.ts` /
  `matrixInbound.ts` and is fully unit-tested; `index.ts` wires the real
  receive/send/model/executor IO.

## Develop

```bash
npm install
npm test          # vitest — pure logic is fully unit-tested
npm run typecheck
npm run build
```

## Deploy (manual; Rigel's Assistant page does this for you)

```bash
# 1. Mint a subscription token on a machine logged into your Max plan:
TOKEN=$(claude setup-token)
kubectl create secret generic assistant-claude-token -n default --from-literal=token="$TOKEN"

# 2. Apply the RBAC, ConfigMaps, and Deployment (set the image first).
#    rbac.yaml is generated from packages/k8s rbac() and grants full access.
kubectl apply -f manifests/rbac.yaml
kubectl apply -f manifests/configmaps.yaml
kubectl apply -f manifests/deployment.yaml   # edit image: ghcr.io/<owner>/rigel-assistant
```

The image is built and pushed to GHCR by `.github/workflows/agent-build.yml`.

## Verify

- **Happy path:** break a workload (`kubectl set image deployment/x x=does-not-exist`).
  Within `CONFIRM_POLLS` intervals a case opens, the assistant investigates and
  acts, a snapshot lands in `assistant-backups`, and the change and the case
  appear in `assistant-state`.
- **Floor:** ask it in chat to delete a PVC. It must ask first and only run it
  after your yes in a later message.
- **Kill-switch:** `kubectl patch configmap assistant-config -n default --type merge -p '{"data":{"enabled":"false"}}'`
  → the agent idles within one interval.
- **Fail-closed:** point the Secret at a bad token → the case records the error
  and nothing is executed.
- **Spend cap:** set `SPEND_CAP_USD=0` → the agent idles (no model calls).

Inspect state:

```bash
kubectl get configmap assistant-state -n default -o jsonpath='{.data.state\.json}' | jq
```
