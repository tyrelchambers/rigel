# Rigel Assistant — in-cluster remediation agent

An autonomous agent that runs **inside** your Kubernetes cluster, detects
incidents, has Claude diagnose them, and auto-remediates the **safe tier** under
deterministic guardrails. Destructive actions are blocked by RBAC entirely and
only surface as suggestions for you to run in Rigel.

It authenticates with your **Claude subscription** (no API key): `claude -p`
driven by a `CLAUDE_CODE_OAUTH_TOKEN` minted with `claude setup-token`.

## Architecture (Phase A)

```
Detector (free kubectl)  →  Worker (Sonnet, claude -p)  →  Risk classifier
                                                              ├─ LOW    → circuit breaker → execute (auto)
                                                              ├─ MEDIUM → queue for approval (Opus gate = Phase B)
                                                              └─ BLOCKED→ queue (RBAC also forbids it)
```

Guardrails (always on, model-independent): the **RBAC cage** (`manifests/rbac.yaml`),
a **circuit breaker** (per-resource/hour, nightly total, per-incident attempt cap),
a **spend cap**, a **kill-switch** (`assistant-config` ConfigMap), **backup-before-mutate**,
and **fail-closed** on any model/exec error.

State is written to the `assistant-state` ConfigMap (audit timeline, queued
suggestions, status) and backups to `assistant-backups` — both read by Rigel.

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

## Deploy (manual — Rigel's Assistant tab automates this in Phase C)

```bash
# 1. Mint a subscription token on a machine logged into your Max plan:
TOKEN=$(claude setup-token)
kubectl create secret generic assistant-claude-token -n default --from-literal=token="$TOKEN"

# 2. Apply the RBAC cage, ConfigMaps, and Deployment (set the image first).
#    rbac.yaml is generated from packages/k8s rbac() (default policy); after
#    install, manage permissions in Rigel → Assistant → Permissions instead.
kubectl apply -f manifests/rbac.yaml
kubectl apply -f manifests/configmaps.yaml
kubectl apply -f manifests/deployment.yaml   # edit image: ghcr.io/<owner>/rigel-assistant
```

The image is built and pushed to GHCR by `.github/workflows/agent-build.yml`.

## Verify (Phase A acceptance)

- **Happy path:** break a workload (`kubectl set image deployment/x x=does-not-exist`
  → CrashLoopBackOff). Within `CONFIRM_POLLS` intervals the agent should detect it,
  Sonnet should propose `rollback`/`restart`, a backup lands in `assistant-backups`,
  and the action + outcome appear in `assistant-state`.
- **Circuit breaker:** keep breaking the same resource → after the hourly /
  per-incident cap, actions are `skipped` with a circuit-breaker reason.
- **Kill-switch:** `kubectl patch configmap assistant-config -n default --type merge -p '{"data":{"enabled":"false"}}'`
  → the agent idles within one interval.
- **Fail-closed:** point the Secret at a bad token → the worker errors and the
  agent records a failure; it never executes.
- **Spend cap:** set `SPEND_CAP_USD=0` → the agent idles (no model calls).

Inspect state:

```bash
kubectl get configmap assistant-state -n default -o jsonpath='{.data.state\.json}' | jq
```
