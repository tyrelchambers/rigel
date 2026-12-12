import { useEffect, useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { filterByNamespace, useCluster } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthSummary } from "@/panels/components/health/tones";
import { buildRbacAccessPrompt } from "@/panels/components/chatHandoffPrompts";
import type { ActionBlock } from "@/lib/api";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { editYaml } from "@/store/yamlViewer";
import {
  DropdownMenu,
  DropdownMenuTrigger,
  DropdownMenuContent,
  DropdownMenuItem,
} from "@/components/ui/dropdown-menu";
import { isAssistantManaged } from "@rigel/k8s";
import { buildDeleteAction } from "./rbacActions";
import type {
  ClusterRole,
  ClusterRoleBinding,
  Grant,
  ListSubject,
  Role,
  RoleBinding,
  RbacView,
  ScopeFilter,
} from "./types";
import { sortByName, sortByNamespaceName, matchesSearch } from "./rbacDisplay";
import { grantRisk } from "./risk";
import {
  collectSubjects,
  effectiveGrants,
  rbacCounts,
  resolveRoleRules,
  subjectsForRole,
} from "./access";
import { RbacStatusStrip } from "./components/RbacStatusStrip";
import { RbacList, type RoleItem } from "./components/RbacList";
import { RoleDetail } from "./components/RoleDetail";
import { RoleEditor, type RoleTarget } from "./components/RoleEditor";
import { BindingEditor, type BindingTarget } from "./components/BindingEditor";
import { POWER_GROUPS, summarizeSubject, type PowerGroup } from "./accessHealth";
import { SubjectDrawer } from "./SubjectDrawer";
import { SubjectRow } from "./SubjectRow";

type RunsAs = { metadata: { name: string; namespace?: string; ownerReferences?: { kind: string; name: string }[] }; spec?: { serviceAccountName?: string } };

const POWER_RANK: Record<PowerGroup, number> = { anything: 0, some: 1, read: 2, system: 3 };

/** The workload behind a pod: its owner, or a ReplicaSet's Deployment. */
function workloadOf(pod: RunsAs): { kind: string; name: string } {
  const ref = pod.metadata.ownerReferences?.[0];
  if (!ref) return { kind: "Pod", name: pod.metadata.name };
  const rs = ref.kind === "ReplicaSet" ? /^(.*)-[a-z0-9]{6,10}$/.exec(ref.name) : null;
  return rs ? { kind: "Deployment", name: rs[1] } : { kind: ref.kind, name: ref.name };
}

function values<T>(rec: Record<string, T> | undefined): T[] {
  return Object.values(rec ?? {});
}

export default function RbacPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);

  const [view, setView] = useState<RbacView>("subjects");
  const [scope, setScope] = useState<ScopeFilter>("all");
  const [search, setSearch] = useState("");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [roleEditor, setRoleEditor] = useState<{ target: RoleTarget | null } | null>(null);
  const [bindingEditor, setBindingEditor] = useState<{ target: BindingTarget | null } | null>(null);
  const [groupFilter, setGroupFilter] = useState<PowerGroup | "all">("all");
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["system"]));
  const [sortValue, setSortValue] = useState("power");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");

  useEffect(() => {
    // Subjects are derived from bindings, so ServiceAccounts aren't watched here
    // (an unbound SA has no access to analyze). Pods say which workloads run as
    // each service account.
    subscribe("pods", "*");
    subscribe("roles", "*");
    subscribe("rolebindings", "*");
    subscribe("clusterroles", "*");
    subscribe("clusterrolebindings", "*");
    return () => {
      unsubscribe("pods", "*");
      unsubscribe("roles", "*");
      unsubscribe("rolebindings", "*");
      unsubscribe("clusterroles", "*");
      unsubscribe("clusterrolebindings", "*");
    };
  }, []);

  const roles = useMemo(
    () => sortByNamespaceName(filterByNamespace(resources["roles"] as Record<string, Role>, namespaceFilter)),
    [resources, namespaceFilter],
  );
  const clusterRoles = useMemo(
    () => sortByName(values<ClusterRole>(resources["clusterroles"] as Record<string, ClusterRole>)),
    [resources],
  );
  const roleBindings = useMemo(
    () => filterByNamespace(resources["rolebindings"] as Record<string, RoleBinding>, namespaceFilter),
    [resources, namespaceFilter],
  );
  const clusterRoleBindings = useMemo(
    () => values<ClusterRoleBinding>(resources["clusterrolebindings"] as Record<string, ClusterRoleBinding>),
    [resources],
  );

  // Scope filters which bindings/roles are ENUMERATED (listed + counted). Rule
  // RESOLUTION always uses the full role pools (roles/clusterRoles), because a
  // namespaced RoleBinding can reference a ClusterRole — emptying the cluster
  // role pool under "namespaced" scope would hide those rules and under-report
  // danger. So `listRoles`/`listClusterRoles` drive the Roles list only.
  const scopedRB = scope === "cluster" ? [] : roleBindings;
  const scopedCRB = scope === "namespaced" ? [] : clusterRoleBindings;
  const listRoles = scope === "cluster" ? [] : roles;
  const listClusterRoles = scope === "namespaced" ? [] : clusterRoles;

  const counts = useMemo(
    () => rbacCounts(scopedRB, scopedCRB, listRoles, listClusterRoles, roles, clusterRoles),
    [scopedRB, scopedCRB, listRoles, listClusterRoles, roles, clusterRoles],
  );

  const subjects = useMemo(
    () =>
      collectSubjects(scopedRB, scopedCRB, roles, clusterRoles).filter((s) =>
        matchesSearch([s.name, s.kind, s.namespace], search),
      ),
    [scopedRB, scopedCRB, roles, clusterRoles, search],
  );

  const roleItems: RoleItem[] = useMemo(() => {
    const rItems: RoleItem[] = listRoles.map((r) => ({
      key: `Role ${r.metadata.namespace ?? ""} ${r.metadata.name}`,
      kind: "Role",
      name: r.metadata.name,
      namespace: r.metadata.namespace,
      dangerous: grantRisk(r.rules) === "dangerous",
    }));
    const cItems: RoleItem[] = listClusterRoles.map((r) => ({
      key: `ClusterRole  ${r.metadata.name}`,
      kind: "ClusterRole",
      name: r.metadata.name,
      dangerous: grantRisk(r.rules) === "dangerous",
    }));
    return [...rItems, ...cItems].filter((r) => matchesSearch([r.name, r.kind, r.namespace], search));
  }, [listRoles, listClusterRoles, search]);

  // Default-select the first item when the view or its list changes.
  const listKeys = view === "subjects" ? subjects.map((s) => s.key) : roleItems.map((r) => r.key);
  useEffect(() => {
    if (view === "subjects") {
      if (selectedKey && !listKeys.includes(selectedKey)) setSelectedKey(null);
      return;
    }
    if (selectedKey && listKeys.includes(selectedKey)) return;
    setSelectedKey(listKeys[0] ?? null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, listKeys.join("|")]);

  const selectedRole = roleItems.find((r) => r.key === selectedKey) ?? null;
  // The assistant's own ClusterRole is driven by a stored policy — editing it
  // here would bypass that store and be reverted by reconcile, so we route the
  // operator to Assistant → Permissions instead of the generic editor.
  const assistantManaged = useMemo(
    () =>
      selectedRole?.kind === "ClusterRole" &&
      isAssistantManaged(clusterRoles.find((r) => r.metadata.name === selectedRole.name)?.metadata.labels),
    [selectedRole, clusterRoles],
  );


  const usedBy = useMemo(() => {
    const m = new Map<string, { kind: string; name: string }[]>();
    for (const pod of values<RunsAs>(resources["pods"] as Record<string, RunsAs>)) {
      const key = `${pod.metadata.namespace ?? "default"}/${pod.spec?.serviceAccountName ?? "default"}`;
      const w = workloadOf(pod);
      const list = m.get(key) ?? [];
      if (!list.some((x) => x.kind === w.kind && x.name === w.name)) m.set(key, [...list, w]);
    }
    return m;
  }, [resources]);
  const usedByOf = (s: ListSubject) => (s.kind === "ServiceAccount" ? (usedBy.get(`${s.namespace ?? "default"}/${s.name}`) ?? []) : []);

  const analyzed = useMemo(
    () =>
      subjects.map((s) => {
        const g = effectiveGrants(s.key, scopedRB, scopedCRB, roles, clusterRoles);
        return { subject: s, grants: g, summary: summarizeSubject(s, g, usedByOf(s).map((u) => u.name)) as HealthSummary<PowerGroup> };
      }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [subjects, scopedRB, scopedCRB, roles, clusterRoles, usedBy],
  );
  type Analyzed = (typeof analyzed)[number];
  const subjectSorts: SortOption<Analyzed>[] = [
    { value: "power", label: "Most access", compare: (a, b) => POWER_RANK[a.summary.group] - POWER_RANK[b.summary.group] || b.grants.length - a.grants.length },
    { value: "name", label: "Name", compare: (a, b) => a.subject.name.localeCompare(b.subject.name) },
  ];
  const subjectEntries = applySort(analyzed, subjectSorts.find((o) => o.value === sortValue), sortDir).map((a) => ({ item: a, key: a.subject.key, summary: a.summary }));
  const shownSubjects = groupFilter === "all" ? subjectEntries : subjectEntries.filter((e) => e.summary.group === groupFilter);
  const selectedAnalyzed = analyzed.find((a) => a.subject.key === selectedKey);

  const roleRules = selectedRole
    ? resolveRoleRules(
        { kind: selectedRole.kind, name: selectedRole.name },
        selectedRole.namespace,
        roles,
        clusterRoles,
      )
    : [];
  const boundSubjects = selectedRole
    ? subjectsForRole(
        { kind: selectedRole.kind, name: selectedRole.name, namespace: selectedRole.namespace },
        scopedRB,
        scopedCRB,
      )
    : [];

  function askAboutSubject(s: ListSubject) {
    handoffToChat(buildRbacAccessPrompt(s));
  }

  function deleteRoleItem(r: RoleItem) {
    setPendingAction(
      buildDeleteAction(r.kind === "ClusterRole" ? "clusterrole" : "role", r.name, r.namespace),
    );
  }
  function editRoleYaml(r: RoleItem) {
    editYaml(r.kind === "ClusterRole" ? "clusterrole" : "role", r.name, r.namespace);
  }
  function bindingResourceKind(g: Grant) {
    return g.bindingKind === "RoleBinding" ? ("rolebinding" as const) : ("clusterrolebinding" as const);
  }
  function bindingNamespace(g: Grant) {
    return g.scope.kind === "Namespaced" ? g.scope.namespace : undefined;
  }
  function deleteBinding(g: Grant) {
    setPendingAction(buildDeleteAction(bindingResourceKind(g), g.bindingName, bindingNamespace(g)));
  }
  function editBindingYaml(g: Grant) {
    editYaml(bindingResourceKind(g), g.bindingName, bindingNamespace(g));
  }
  function openRoleEditor(r: RoleItem) {
    const pool = r.kind === "ClusterRole" ? clusterRoles : roles;
    const obj = pool.find(
      (x) => x.metadata.name === r.name && (r.kind === "ClusterRole" || x.metadata.namespace === r.namespace),
    );
    setRoleEditor({
      target: {
        kind: r.kind,
        name: r.name,
        namespace: r.namespace,
        labels: obj?.metadata.labels,
        annotations: obj?.metadata.annotations,
        rules: obj?.rules ?? [],
      },
    });
  }
  function openBindingEditor(g: Grant, focusSubjects = false) {
    const pool = g.bindingKind === "RoleBinding" ? roleBindings : clusterRoleBindings;
    const ns = g.scope.kind === "Namespaced" ? g.scope.namespace : undefined;
    const obj = pool.find(
      (x) => x.metadata.name === g.bindingName && (g.bindingKind === "ClusterRoleBinding" || x.metadata.namespace === ns),
    );
    setBindingEditor({
      target: {
        kind: g.bindingKind,
        name: g.bindingName,
        namespace: ns,
        labels: obj?.metadata.labels,
        annotations: obj?.metadata.annotations,
        roleRef: obj?.roleRef ?? g.roleRef,
        subjects: obj?.subjects ?? [],
        focusSubjects,
      },
    });
  }
  function newObject(kind: "Role" | "ClusterRole" | "RoleBinding" | "ClusterRoleBinding") {
    if (kind === "Role" || kind === "ClusterRole") {
      setRoleEditor({ target: { kind, name: "", namespace: "default", rules: [] } });
    } else {
      setBindingEditor({
        target: { kind, name: "", namespace: "default", roleRef: { kind: "Role", name: "" }, subjects: [] },
      });
    }
  }
  function applyFromEditor(result: { yaml: string; label: string }) {
    setRoleEditor(null);
    setBindingEditor(null);
    setPendingAction({ kind: "applyManifest", label: result.label, manifest: result.yaml });
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Access" subtitle="Who can do what, to what" count={view === "subjects" ? shownSubjects.length : undefined} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder={view === "subjects" ? "Search user, group, service account" : "Search role"} className="w-56" />
        <PanelSelect value={view} onValueChange={(v) => setView(v as RbacView)} ariaLabel="Show" className="max-w-44">
          <option value="subjects">Show: Who has access</option>
          <option value="roles">Show: Roles</option>
        </PanelSelect>
        {view === "subjects" && (
          <PanelSort options={subjectSorts} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
        )}
        <DropdownMenu>
          <DropdownMenuTrigger
            aria-label="New RBAC object"
            className="flex items-center gap-1.5 rounded-[var(--radius-md)] border border-[var(--border-strong)] px-3 py-1.5 text-sm text-[var(--fg-primary)] hover:bg-white/[0.04]"
          >
            <FontAwesomeIcon icon={faPlus} className="size-[14px]" /> New
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuItem onClick={() => newObject("Role")}>Role</DropdownMenuItem>
            <DropdownMenuItem onClick={() => newObject("ClusterRole")}>ClusterRole</DropdownMenuItem>
            <DropdownMenuItem onClick={() => newObject("RoleBinding")}>RoleBinding</DropdownMenuItem>
            <DropdownMenuItem onClick={() => newObject("ClusterRoleBinding")}>ClusterRoleBinding</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      {view === "subjects" ? (
        <HealthGroupedList
          entries={subjectEntries}
          groups={POWER_GROUPS}
          filter={groupFilter}
          onFilterChange={setGroupFilter}
          collapsed={collapsed}
          onCollapsedChange={setCollapsed}
          renderRow={(entry) => (
            <SubjectRow
              subject={entry.item.subject}
              grants={entry.item.grants}
              rowKey={entry.key}
              summary={entry.summary}
              selected={entry.key === selectedKey}
              onAsk={() => askAboutSubject(entry.item.subject)}
              onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
            />
          )}
          drawer={
            selectedAnalyzed && (
              <SubjectDrawer
                key={selectedKey}
                subject={selectedAnalyzed.subject}
                grants={selectedAnalyzed.grants}
                summary={selectedAnalyzed.summary}
                usedBy={usedByOf(selectedAnalyzed.subject)}
                onAsk={() => askAboutSubject(selectedAnalyzed.subject)}
                onEditBinding={(g) => openBindingEditor(g)}
                onEditBindingYaml={editBindingYaml}
                onDeleteBinding={deleteBinding}
                onClose={() => setSelectedKey(null)}
              />
            )
          }
        >
          {!isLoading && subjects.length === 0 && <p className="px-4 py-4 text-sm text-muted-foreground">No one has been granted access yet.</p>}
          {subjects.length > 0 && shownSubjects.length === 0 && <p className="px-5 py-4 text-sm text-muted-foreground">No one matches your filters</p>}
        </HealthGroupedList>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-4 p-4">
          <RbacStatusStrip counts={counts} scope={scope} onScopeChange={setScope} />
          <div className="flex min-h-0 flex-1 gap-6">
            <RbacList
              view={view}
              onViewChange={setView}
              subjects={subjects}
              roleItems={roleItems}
              selectedKey={selectedKey}
              onSelectSubject={(s) => setSelectedKey(s.key)}
              onSelectRole={(r) => setSelectedKey(r.key)}
            />
            <div className="flex min-w-0 flex-1 overflow-auto">
              {roleItems.length === 0 ? (
                <p className="text-sm text-[var(--fg-tertiary)]">No roles found.</p>
              ) : selectedRole ? (
                <RoleDetail
                  roleName={selectedRole.name}
                  roleKind={selectedRole.kind}
                  roleNamespace={selectedRole.namespace}
                  rules={roleRules}
                  boundSubjects={boundSubjects}
                  onEdit={assistantManaged ? undefined : () => openRoleEditor(selectedRole)}
                  onEditYaml={assistantManaged ? undefined : () => editRoleYaml(selectedRole)}
                  onDelete={assistantManaged ? undefined : () => deleteRoleItem(selectedRole)}
                  assistantManaged={assistantManaged}
                />
              ) : null}
            </div>
          </div>
        </div>
      )}

      <ConfirmSheet
        action={pendingAction}
        open={!!pendingAction}
        onClose={() => setPendingAction(null)}
      />

      {roleEditor && (
        <RoleEditor
          target={roleEditor.target}
          open
          onClose={() => setRoleEditor(null)}
          onApply={applyFromEditor}
          onEditYaml={
            roleEditor.target
              ? () => {
                  const t = roleEditor.target!;
                  setRoleEditor(null);
                  editYaml(t.kind === "ClusterRole" ? "clusterrole" : "role", t.name, t.namespace);
                }
              : undefined
          }
        />
      )}

      {bindingEditor && (
        <BindingEditor
          target={bindingEditor.target}
          open
          roleOptions={[
            ...roles.map((r) => ({ kind: "Role" as const, name: r.metadata.name, namespace: r.metadata.namespace })),
            ...clusterRoles.map((r) => ({ kind: "ClusterRole" as const, name: r.metadata.name })),
          ]}
          rulesForRole={(kind, name, ns) =>
            resolveRoleRules({ kind, name }, ns, roles, clusterRoles)
          }
          onClose={() => setBindingEditor(null)}
          onApply={applyFromEditor}
          onEditYaml={
            bindingEditor.target && bindingEditor.target.name
              ? () => {
                  const t = bindingEditor.target!;
                  setBindingEditor(null);
                  editYaml(t.kind === "RoleBinding" ? "rolebinding" : "clusterrolebinding", t.name, t.namespace);
                }
              : undefined
          }
        />
      )}
    </div>
  );
}
