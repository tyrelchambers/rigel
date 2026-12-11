import type { HealthSummary } from "@/panels/components/health/tones";
import { configKey, type ConfigConsumer } from "@/panels/components/health/configUsage";
import { SYSTEM_NAMESPACES } from "@/panels/namespaces/namespaceHealth";
import type { ConfigMap } from "./types";

export type ConfigMapGroup = "missing" | "used" | "unused" | "system";

export const CONFIGMAP_GROUPS: { value: ConfigMapGroup; label: string }[] = [
  { value: "missing", label: "Missing but needed" },
  { value: "used", label: "In use" },
  { value: "unused", label: "Not used by anything" },
  { value: "system", label: "System" },
];

/** Published into every namespace by Kubernetes itself. */
const SYSTEM_NAMES = new Set(["kube-root-ca.crt"]);

/** A ConfigMap, or one that pods ask for but that doesn't exist (`configMap: null`). */
export interface ConfigMapItem {
  name: string;
  namespace: string;
  configMap: ConfigMap | null;
  consumers: ConfigConsumer[];
}

/** Every ConfigMap, plus a stand-in for each one a pod needs but can't find. */
export function configMapItems(configMaps: ConfigMap[], consumers: Map<string, ConfigConsumer[]>, namespaceFilter: string | null): ConfigMapItem[] {
  const items: ConfigMapItem[] = configMaps.map((cm) => {
    const namespace = cm.metadata.namespace ?? "default";
    return { name: cm.metadata.name, namespace, configMap: cm, consumers: consumers.get(configKey(namespace, cm.metadata.name)) ?? [] };
  });
  const present = new Set(items.map((i) => configKey(i.namespace, i.name)));
  for (const [key, list] of consumers) {
    if (present.has(key) || list.every((c) => c.optional)) continue;
    const [namespace, name] = key.split("/");
    if (namespaceFilter && namespace !== namespaceFilter) continue;
    items.push({ name, namespace, configMap: null, consumers: list.filter((c) => !c.optional) });
  }
  return items;
}

export function summarizeConfigMap(item: ConfigMapItem): HealthSummary<ConfigMapGroup> {
  if (!item.configMap) {
    const names = item.consumers.map((c) => c.name);
    const who = names.length === 1 ? names[0] : `${names.length} apps`;
    return {
      group: "missing",
      tone: "failing",
      status: "Missing",
      reason: `${who} ${names.length === 1 ? "expects" : "expect"} it, but it doesn't exist`,
      problem: {
        headline: `${item.name} doesn't exist`,
        detail: `${names.join(", ")} ${names.length === 1 ? "reads" : "read"} it and won't start until it's created in ${item.namespace}, or until ${names.length === 1 ? "its" : "their"} spec stops asking for it.`,
      },
    };
  }
  if (SYSTEM_NAMESPACES.has(item.namespace) || SYSTEM_NAMES.has(item.name)) {
    return { group: "system", tone: "inactive", status: null, reason: null, problem: null };
  }
  if (item.consumers.length === 0) {
    return { group: "unused", tone: "inactive", status: null, reason: null, problem: null };
  }
  return { group: "used", tone: "ok", status: null, reason: null, problem: null };
}

