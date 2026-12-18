// catalog.json schema + install logic — ported from Sources/Rigel/Catalog/.
// Loaded identically by the Swift and web apps (docs/parity/contracts.md §3).

export type {
  AppCategory,
  AppRequirements,
  SecretFormat,
  SecretFieldSpec,
  InstallMode,
  InstallDescriptor,
  CatalogApp,
  AppUpgrade,
  UpgradeStrategy,
  UpgradeJob,
  UpgradeCommand,
  UpgradeBreaking,
  UpgradeDep,
  DeploymentLike,
  StatefulSetLike,
  DaemonSetLike,
  PodLike,
} from "./types";
export {
  APP_CATEGORIES,
  categoryDisplayName,
  isBaked,
  CATALOG_APP_ANNOTATION,
  CATALOG_CONTAINER_ANNOTATION,
  boundAppID,
  boundContainer,
} from "./types";

export { loadCatalog, CATALOG } from "./loader";

export { substitute } from "./substitute";

export * from "./addons";

export {
  imageRepoPath,
  repoPathsMatch,
  repoURLForImage,
  installedAppIDs,
  installedImages,
  runningImageDigest,
} from "./detection";

export type {
  ImageReference,
  ReleaseVersion,
  UpdateStatus,
  InstalledImage,
  TagSource,
  FetchLike,
  ResolverOptions,
} from "./updates";
export {
  parseImageRef,
  parseReleaseVersion,
  versionLess,
  newestStableTag,
  pickLatestVersion,
  statusFromTags,
  schemeComparable,
  isNewerRelease,
  statusFromRelease,
  ownerRepo,
  DockerHubTagSource,
  GHCRTagSource,
  GitHubReleaseSource,
  tagSourceFor,
  registryIsKnown,
  UpdateResolver,
} from "./updates";

export type { ManifestPlaceholder } from "./placeholder";
export {
  MARKER,
  scanPlaceholders,
  substitutePlaceholders,
  hasUnfilledMarkers,
  validateManifestShape,
} from "./placeholder";

export { generateSecret } from "./randomSecret";

export { UPGRADE_STRATEGIES, UPGRADE_STALE_DAYS, strategyLabel, upgradeProblems, staleUpgrades, daysSinceVerified, renderUpgradeDocs } from "./upgrades";

export type { ResourceCount, ResourceRef, ResourceDoc } from "./resourceSummary";
export { summarizeResources, listResources, listResourceDocs, joinResourceDocs } from "./resourceSummary";
