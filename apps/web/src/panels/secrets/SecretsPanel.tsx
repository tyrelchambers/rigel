import { useEffect, useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { Secret } from "@rigel/k8s";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml, editYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { Button } from "@/components/ui/button";
import type { ActionBlock } from "@/lib/api";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { CONSUMER_KINDS, configConsumers, configItems, configKey } from "@/panels/components/health/configUsage";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import type { Pod } from "@/panels/pods/types";
import { SecretEditor } from "./SecretEditor";
import { SecretDrawer } from "./SecretDrawer";
import { SecretRow } from "./SecretRow";
import { SECRET_GROUPS, rejectedPullSecrets, secretCert, summarizeSecret, type SecretGroup, type SecretItem } from "./secretHealth";
import type { SecretActions } from "./secretMenu";
import { matchesSearch, secretTypeDisplayName } from "./secretsDisplay";

// CREATE + EDIT go through SecretEditor → POST /api/apply. Values are decoded in
// the browser only when asked for, and never searched.

type Entry = HealthEntry<SecretItem, HealthSummary<SecretGroup>>;

function itemKey(i: SecretItem): string {
  return i.object?.metadata.uid || `missing:${configKey(i.namespace, i.name)}`;
}

export default function SecretsPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const setNamespaceFilter = useCluster((s) => s.setNamespaceFilter);
  const access = useCluster((s) => s.accessByKind["secrets"]);

  const [search, setSearch] = useState("");
  const [typeFilter, setTypeFilter] = useState("all");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<SecretGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["system"]));
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [pendingNotice, setPendingNotice] = useState<string | null>(null);

  const [editorOpen, setEditorOpen] = useState(false);
  const [editTarget, setEditTarget] = useState<Secret | null>(null);
  const [seed, setSeed] = useState<{ name: string; namespace: string } | null>(null);

  function openEditor(target: Secret | null, from: { name: string; namespace: string } | null = null) {
    setEditTarget(target);
    setSeed(from);
    setEditorOpen(true);
  }

  // Deep link: /secrets?q=<name> seeds the search across all namespaces.
  useEffect(() => {
    const q = new URLSearchParams(window.location.search).get("q");
    if (q) {
      setSearch(q);
      setNamespaceFilter(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    for (const k of ["secrets", ...CONSUMER_KINDS]) subscribe(k, "*");
    return () => {
      for (const k of ["secrets", ...CONSUMER_KINDS]) unsubscribe(k, "*");
    };
  }, []);

  const items = useMemo(() => {
    const secrets = filterByNamespace<Secret>(resources["secrets"] as Record<string, Secret> | undefined, namespaceFilter);
    return configItems(secrets, configConsumers("secret", resources), namespaceFilter);
  }, [resources, namespaceFilter]);
  const summaries = useMemo(() => {
    const rejected = rejectedPullSecrets(Object.values((resources["pods"] ?? {}) as Record<string, Pod>));
    const now = new Date();
    return new Map(items.map((i) => [i, summarizeSecret(i, rejected, now)]));
  }, [items, resources]);

  const types = useMemo(
    () => [...new Set(items.flatMap((i) => (i.object ? [secretTypeDisplayName(i.object.type)] : [])))].sort(),
    [items],
  );

  const sortOptions: SortOption<SecretItem>[] = [
    { value: "name", label: "Name", compare: (a, b) => a.name.localeCompare(b.name) },
    { value: "namespace", label: "Namespace", compare: (a, b) => a.namespace.localeCompare(b.namespace) || a.name.localeCompare(b.name) },
    {
      value: "expiry",
      label: "Expires soonest",
      compare: (a, b) =>
        (a.object ? (secretCert(a.object)?.notAfter.getTime() ?? Infinity) : Infinity) -
        (b.object ? (secretCert(b.object)?.notAfter.getTime() ?? Infinity) : Infinity),
    },
  ];

  const entries: Entry[] = applySort(
    items.filter(
      (i) => matchesSearch(i, search) && (typeFilter === "all" || (i.object && secretTypeDisplayName(i.object.type) === typeFilter)),
    ),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: itemKey(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = items.find((i) => itemKey(i) === selectedKey);

  const existing = useMemo(() => items.flatMap((i) => (i.object ? [i.object] : [])), [items]);
  useFocusRow("secret", existing, (s) => s.metadata.uid, (k) => {
    setSelectedKey(k);
    setGroupFilter("all");
    setTypeFilter("all");
    setSearch("");
    setCollapsed(new Set());
  });

  function actionsFor(i: SecretItem): SecretActions {
    const { name, namespace, object: secret } = i;
    return {
      ask: () => handoffToChat(buildHandoffPrompt("secret", name, namespace, summaries.get(i)?.group === "attention" ? "Errors" : "Explain")),
      edit: () => openEditor(secret, secret ? null : { name, namespace }),
      viewYaml: () => viewYaml("secret", name, namespace),
      editYaml: () => editYaml("secret", name, namespace),
      remove: () => {
        setPendingNotice(
          i.consumers.length > 0
            ? `${i.consumers.map((c) => c.name).join(", ")} ${i.consumers.length === 1 ? "uses" : "use"} it and will fail without it.`
            : null,
        );
        setPendingAction({ kind: "deleteResource", resourceKind: "secret", name, namespace, destructive: true, label: `Delete Secret ${name}` });
      },
    };
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Secrets" subtitle="Encrypted key/value pairs" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name, key, type" className="w-56" />
        <PanelSelect value={typeFilter} onValueChange={setTypeFilter} ariaLabel="Type" className="max-w-44">
          <option value="all">All types</option>
          {types.map((t) => (
            <option key={t} value={t}>
              {t}
            </option>
          ))}
        </PanelSelect>
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
        <Button size="sm" onClick={() => openEditor(null)}>
          <FontAwesomeIcon icon={faPlus} className="size-3" aria-hidden /> New
        </Button>
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={SECRET_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <SecretRow
            item={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <SecretDrawer
              key={selectedKey}
              item={selected}
              summary={summaries.get(selected)!}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && items.length === 0 && <LoadingState message="Loading secrets…" />}
        {items.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="secrets" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No secrets found</p>
          ))}
        {!isLoading && items.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No secrets match your filters</p>
        )}
      </HealthGroupedList>

      <SecretEditor target={editTarget} seed={seed} open={editorOpen} onClose={() => setEditorOpen(false)} onApplied={() => setEditorOpen(false)} />
      <ConfirmSheet action={pendingAction} notice={pendingNotice} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
