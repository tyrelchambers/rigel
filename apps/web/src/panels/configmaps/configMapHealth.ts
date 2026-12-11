import type { HealthSummary } from "@/panels/components/health/tones";
import { missingSummary, type ConfigItem } from "@/panels/components/health/configUsage";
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

export type ConfigMapItem = ConfigItem<ConfigMap>;

export function summarizeConfigMap(item: ConfigMapItem): HealthSummary<ConfigMapGroup> {
  if (!item.object) return missingSummary(item, "missing");
  if (SYSTEM_NAMESPACES.has(item.namespace) || SYSTEM_NAMES.has(item.name)) {
    return { group: "system", tone: "inactive", status: null, reason: null, problem: null };
  }
  if (item.consumers.length === 0) {
    return { group: "unused", tone: "inactive", status: null, reason: null, problem: null };
  }
  return { group: "used", tone: "ok", status: null, reason: null, problem: null };
}

