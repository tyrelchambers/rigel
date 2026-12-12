import type { ClusterContext } from "@/lib/api";

/**
 * Auto-open onboarding only while no cluster is attached. Keyed off contexts
 * alone: an app with no cluster has nothing to show, and an app that already
 * has one is set up, whether or not this window ever saw the wizard finish.
 *
 * It used to also require a "finished onboarding" flag in localStorage, but
 * that flag is per-origin and the desktop window's origin includes a port that
 * can change between launches, so a connected user kept landing in the wizard.
 */
export function shouldAutoOpenOnboarding(opts: { contexts: ClusterContext[] | undefined }): boolean {
  if (opts.contexts === undefined) return false; // still loading
  return opts.contexts.length === 0;
}
