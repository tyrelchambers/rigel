import { differenceInCalendarDays, differenceInMinutes, formatDistanceStrict } from "date-fns";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { CertView, ChallengeNode, RequestNode } from "./types";

export type CertificateGroup = "attention" | "renewing" | "valid";

export const CERTIFICATE_GROUPS: { value: CertificateGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "renewing", label: "Renewing" },
  { value: "valid", label: "Valid" },
];

/** cert-manager renews 30 days out by default; this close, renewal has failed. */
export const EXPIRY_WARNING_DAYS = 14;
/** An ACME issuance normally finishes in a minute or two. */
const STUCK_MINUTES = 30;

const BAD_STATES = new Set(["invalid", "errored", "expired"]);

export type StepState = "done" | "active" | "failed" | "waiting";

export interface ProgressStep {
  label: string;
  state: StepState;
  detail: string;
  link?: { kind: string; name: string };
}

const challengeKind = (c: ChallengeNode) => (c.type === "DNS-01" ? "DNS" : c.type === "HTTP-01" ? "HTTP" : c.type);

/** The issuance in flight, or the last one. */
export function latestRequest(v: CertView): RequestNode | undefined {
  return v.requests[0];
}

/** Where the latest issuance stands, step by step. */
export function issuanceSteps(v: CertView, now: Date = new Date()): ProgressStep[] {
  const req = latestRequest(v);
  if (!req) {
    const done = v.ready ? "done" : "waiting";
    return [
      { label: "Requested", state: done, detail: v.ready ? "Issued earlier" : "Not yet" },
      { label: "Issued", state: done, detail: v.ready ? "Valid" : "Waiting for cert-manager to start" },
    ];
  }
  const since = (iso?: string) => (iso ? formatDistanceStrict(iso, now) : "");
  const steps: ProgressStep[] = [{ label: "Requested", state: "done", detail: req.createdAt ? `${since(req.createdAt)} ago` : "Requested" }];

  const order = req.order;
  if (req.approved === "False") steps.push({ label: "Approved", state: "failed", detail: "The request was denied" });
  else if (req.approved === "True" || order)
    steps.push({ label: "Approved", state: "done", detail: order ? `Order created with ${order.issuer.split("/").pop()}` : "Approved", link: order ? { kind: "orders.acme.cert-manager.io", name: order.name } : undefined });
  else steps.push({ label: "Approved", state: "active", detail: "Waiting for approval" });

  if (order) {
    const bad = order.challenges.find((c) => BAD_STATES.has(c.state));
    const open = order.challenges.find((c) => c.state !== "valid");
    if (bad) steps.push({ label: "Proving ownership", state: "failed", detail: `${challengeKind(bad)} challenge for ${bad.dnsName} failed`, link: { kind: "challenges.acme.cert-manager.io", name: bad.name } });
    else if (open)
      steps.push({
        label: "Proving ownership",
        state: "active",
        detail: `${challengeKind(open)} challenge pending${open.createdAt ? ` for ${since(open.createdAt)}` : ""}`,
        link: { kind: "challenges.acme.cert-manager.io", name: open.name },
      });
    else if (BAD_STATES.has(order.state)) steps.push({ label: "Proving ownership", state: "failed", detail: order.reason || `Order ${order.state}` });
    else steps.push({ label: "Proving ownership", state: order.state === "valid" || req.ready ? "done" : "active", detail: order.challenges.length ? "Every domain checked out" : "Waiting for the issuer" });
  }

  const blocked = steps.some((s) => s.state === "failed" || s.state === "active");
  steps.push(
    req.ready
      ? { label: "Issued", state: "done", detail: v.notAfter ? `Valid until ${new Date(v.notAfter).toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" })}` : "Issued" }
      : { label: "Issued", state: blocked ? "waiting" : "active", detail: blocked ? "Waiting on the step above" : "Finishing up" },
  );
  return steps;
}

/** Why an issuance is stuck, in the issuer's own words when it gave any. */
function stuckBecause(v: CertView): { short: string; detail: string } | null {
  const req = latestRequest(v);
  if (!req) return null;
  if (req.approved === "False") return { short: "the request was denied", detail: req.message || "An approver denied the CertificateRequest." };
  const order = req.order;
  const bad = order?.challenges.find((c) => BAD_STATES.has(c.state));
  if (bad) return { short: `the ${challengeKind(bad)} challenge failed`, detail: bad.reason || `${bad.dnsName} didn't pass the ${bad.type} check.` };
  const open = order?.challenges.find((c) => c.state !== "valid");
  if (open)
    return {
      short: `the ${challengeKind(open)} challenge isn't being answered`,
      detail:
        open.reason ||
        (open.type === "DNS-01"
          ? `The issuer is looking for a TXT record at _acme-challenge.${open.dnsName.replace(/^\*\./, "")} and hasn't found it. Check that the DNS provider credentials can edit that zone.`
          : `The issuer can't fetch the challenge file from http://${open.dnsName}/.well-known/acme-challenge/. Check that the domain points at this cluster and port 80 is reachable.`),
    };
  if (order && BAD_STATES.has(order.state)) return { short: `the order ${order.state}`, detail: order.reason || "The issuer gave up on the order." };
  if (req.message) return { short: req.reason || "the issuer reported an error", detail: req.message };
  return null;
}

export function summarizeCertificate(v: CertView, now: Date = new Date()): HealthSummary<CertificateGroup> {
  const req = latestRequest(v);
  const daysLeft = v.notAfter ? differenceInCalendarDays(v.notAfter, now) : null;
  const age = req?.createdAt ? differenceInMinutes(now, req.createdAt) : 0;
  const pending = v.issuing || (req && !req.ready);

  if (pending) {
    const why = stuckBecause(v);
    const failed = why && (req?.approved === "False" || /failed|denied|invalid|errored|expired/.test(why.short));
    if (failed || age >= STUCK_MINUTES) {
      const waited = req?.createdAt ? formatDistanceStrict(req.createdAt, now) : null;
      const headline = why ? `${why.short[0].toUpperCase()}${why.short.slice(1)}` : `Issuing for ${waited}`;
      return {
        group: "attention",
        tone: "failing",
        status: v.ready ? "Renewal stuck" : "Not issued",
        reason: `${waited ? `Stuck for ${waited}` : "Stuck"}${why ? `, ${why.short}` : ""}`,
        problem: { headline, detail: why?.detail ?? "cert-manager started issuing but hasn't finished. Its CertificateRequest events usually say why." },
      };
    }
    return {
      group: "renewing",
      tone: "progressing",
      status: v.ready ? "Renewing" : "Issuing",
      reason: `${v.ready ? "Renewal" : "Issuing"} started ${req?.createdAt ? `${formatDistanceStrict(req.createdAt, now)} ago` : "just now"}`,
      problem: null,
    };
  }

  if (daysLeft !== null && daysLeft <= EXPIRY_WARNING_DAYS) {
    const expired = daysLeft < 0;
    const when = formatDistanceStrict(v.notAfter!, now, { addSuffix: true });
    return {
      group: "attention",
      tone: "failing",
      status: expired ? "Expired" : "Expiring",
      reason: expired ? `Expired ${when}` : `Expires ${when} and hasn't renewed`,
      problem: {
        headline: expired ? `Expired ${when}` : `Expires ${when}`,
        detail: "cert-manager should have renewed it by now. Check the issuer is ready and the domains still point here, then retry.",
      },
    };
  }

  if (!v.ready) {
    const why = stuckBecause(v);
    return {
      group: "attention",
      tone: "failing",
      status: "Not ready",
      reason: why ? why.short[0].toUpperCase() + why.short.slice(1) : "Not ready",
      problem: { headline: "Not ready", detail: why?.detail ?? "cert-manager reports this certificate isn't ready, and nothing is issuing it." },
    };
  }

  return { group: "valid", tone: "ok", status: null, reason: null, problem: null };
}

/** "62 days left", "Expired", "Not issued" */
export function daysLeftText(v: CertView, now: Date = new Date()): string {
  if (!v.notAfter) return "Not issued";
  const d = differenceInCalendarDays(v.notAfter, now);
  if (d < 0) return "Expired";
  return `${d} ${d === 1 ? "day" : "days"} left`;
}
