import { useEffect, useMemo, useState } from "react";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { fetchCertManagerPlugin, type ActionBlock } from "@/lib/api";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import type { Certificate, CertificateRequest, CertView, Challenge, Order } from "./types";
import { CertificateDrawer } from "./CertificateDrawer";
import { CertificateRow } from "./CertificateRow";
import { CERTIFICATE_GROUPS, latestRequest, summarizeCertificate, type CertificateGroup } from "./certificateHealth";
import type { CertificateActions } from "./certificateMenu";
import { buildCertViews, matchesSearch } from "./certificatesDisplay";

// cert-manager TLS. Certificates are joined with their requests, orders and
// challenges so the drawer can show where an issuance is stuck.

const KINDS = [
  "certificates.cert-manager.io",
  "certificaterequests.cert-manager.io",
  "orders.acme.cert-manager.io",
  "challenges.acme.cert-manager.io",
  "ingresses",
] as const;

type Entry = HealthEntry<CertView, HealthSummary<CertificateGroup>>;
type TlsIngress = { metadata: { name: string; namespace?: string; uid?: string }; spec?: { tls?: { secretName?: string }[] } };

export default function CertificatesPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const activeContext = useCluster((s) => s.activeContext);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("expiry");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<CertificateGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [cmctlAvailable, setCmctlAvailable] = useState(false);

  useEffect(() => {
    KINDS.forEach((k) => subscribe(k, "*"));
    return () => KINDS.forEach((k) => unsubscribe(k, "*"));
  }, []);

  // Retry needs cmctl (`kubectl cert-manager renew`).
  useEffect(() => {
    fetchCertManagerPlugin()
      .then(setCmctlAvailable)
      .catch(() => setCmctlAvailable(false));
  }, [activeContext]);

  const views = useMemo(() => {
    const of = <T,>(kind: string) => filterByNamespace(resources[kind] as Record<string, T> | undefined, namespaceFilter);
    return buildCertViews(
      of<Certificate>("certificates.cert-manager.io"),
      of<CertificateRequest>("certificaterequests.cert-manager.io"),
      of<Order>("orders.acme.cert-manager.io"),
      of<Challenge>("challenges.acme.cert-manager.io"),
    );
  }, [resources, namespaceFilter]);
  const summaries = useMemo(() => {
    const now = new Date();
    return new Map(views.map((v) => [v, summarizeCertificate(v, now)]));
  }, [views]);
  const ingresses = useMemo(() => Object.values((resources["ingresses"] ?? {}) as Record<string, TlsIngress>), [resources]);

  const expiry = (v: CertView) => (v.notAfter ? Date.parse(v.notAfter) : -Infinity);
  const sortOptions: SortOption<CertView>[] = [
    { value: "expiry", label: "Expires soonest", compare: (a, b) => expiry(a) - expiry(b) },
    { value: "name", label: "Name", compare: (a, b) => a.name.localeCompare(b.name) },
    { value: "namespace", label: "Namespace", compare: (a, b) => (a.namespace ?? "").localeCompare(b.namespace ?? "") || a.name.localeCompare(b.name) },
  ];

  const entries: Entry[] = applySort(
    views.filter((v) => matchesSearch(v, search)),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: item.uid, summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = views.find((v) => v.uid === selectedKey);

  const certs = useMemo(() => views.map((v) => v.cert), [views]);
  useFocusRow("certificate", certs, (c) => c.metadata.uid, (k) => {
    setSelectedKey(k);
    setGroupFilter("all");
    setSearch("");
    setCollapsed(new Set());
  });

  function actionsFor(v: CertView): CertificateActions {
    const ns = v.namespace ?? "default";
    const order = latestRequest(v)?.order;
    return {
      ask: () => handoffToChat(buildHandoffPrompt("certificate", v.name, v.namespace, summaries.get(v)?.group === "valid" ? "Explain" : "Errors")),
      viewYaml: () => viewYaml("certificate", v.name, v.namespace),
      retry: cmctlAvailable
        ? () => setPendingAction({ kind: "command", args: ["cert-manager", "renew", v.name, "-n", ns], label: `Issue ${v.name} again now` })
        : undefined,
      cancelOrder:
        order && order.state !== "valid"
          ? () => setPendingAction({ kind: "deleteResource", resourceKind: "order", name: order.name, namespace: order.namespace, destructive: true, label: `Cancel order ${order.name}` })
          : undefined,
      deleteSecret: v.secretName
        ? () =>
            setPendingAction({
              kind: "deleteResource",
              resourceKind: "secret",
              name: v.secretName,
              namespace: v.namespace,
              destructive: true,
              label: `Delete ${v.secretName} so cert-manager issues a fresh certificate`,
            })
        : undefined,
    };
  }

  function ingressesFor(v: CertView) {
    return ingresses
      .filter((i) => (i.metadata.namespace ?? "default") === (v.namespace ?? "default") && (i.spec?.tls ?? []).some((t) => t.secretName && t.secretName === v.secretName))
      .map((i) => ({ name: i.metadata.name, uid: i.metadata.uid }));
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Certificates" subtitle="TLS & cert-manager" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name or domain" className="w-56" />
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={CERTIFICATE_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <CertificateRow
            view={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <CertificateDrawer
              key={selectedKey}
              view={selected}
              summary={summaries.get(selected)!}
              ingresses={ingressesFor(selected)}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && views.length === 0 && <LoadingState message="Loading certificates…" />}
        {!isLoading && views.length === 0 && (
          <p className="px-4 py-4 text-sm text-muted-foreground">No certificates found — cert-manager may not be installed.</p>
        )}
        {!isLoading && views.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No certificates match your filters</p>
        )}
      </HealthGroupedList>

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
