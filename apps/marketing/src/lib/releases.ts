// Build-time resolver for the latest desktop release. The download page bakes
// these asset URLs into static hrefs at `astro build`, so a published GitHub
// release must trigger a marketing rebuild (see marketing-build.yml).
//
// Asset names: the native app (.github/workflows/native-release.yml) and older
// Electron releases (electron-builder):
//   mac    Rigel-<version>-<arch>.dmg      (arch: arm64 | x64)
//   win    Rigel-Setup-<version>.exe
//   linux  Rigel-<version>-<arch>.AppImage (arch token may be x86_64)
//          Rigel-<version>-<arch>.deb      (arch token may be amd64)
// We match by extension + arch token, never a hardcoded arch string, so the
// resolver survives electron-builder's per-target arch naming.

const REPO = "tyrelchambers/rigel";
export const RELEASES_URL = `https://github.com/${REPO}/releases`;
export const LATEST_RELEASE_URL = `${RELEASES_URL}/latest`;

/**
 * The GitHub API URL for the release to resolve at build time.
 *
 * When a specific tag is given, fetch that exact release. The `release`
 * workflow event passes the just-published tag (`RIGEL_RELEASE_TAG`) so a
 * release-triggered rebuild resolves the version that was just published.
 * GitHub's `/releases/latest` pointer is CDN-cached and lags a publish by up to
 * ~a minute, so without this the rebuild races the API and bakes the PREVIOUS
 * version. With no tag (push / manual dispatch) fall back to `/latest`.
 */
export function releaseApiUrl(tag?: string | null): string {
  const base = `https://api.github.com/repos/${REPO}/releases`;
  return tag ? `${base}/tags/${encodeURIComponent(tag)}` : `${base}/latest`;
}

export interface ReleaseAsset {
  name: string;
  browser_download_url: string;
}

export interface GitHubRelease {
  tag_name?: string;
  html_url?: string;
  assets?: ReleaseAsset[];
}

export interface ResolvedAssets {
  macArm?: string;
  macIntel?: string;
  win?: string;
  linuxAppImage?: string;
  linuxDeb?: string;
}

export interface ResolvedRelease {
  /** The release version (e.g. "0.2.0"), or null when no release exists. */
  version: string | null;
  /** Link to the release's own page, or the releases list as a fallback. */
  url: string;
  assets: ResolvedAssets;
}

const ARM_TOKENS = ["arm64", "aarch64"];
const INTEL_TOKENS = ["x64", "x86_64", "amd64", "intel"];

function hasToken(name: string, tokens: string[]): boolean {
  const lower = name.toLowerCase();
  return tokens.some((t) => lower.includes(t));
}

/**
 * Pure mapper: GitHub release JSON → version + the five platform asset URLs,
 * matched by file extension and (where it matters) an arch token. Any slot with
 * no matching asset is left `undefined`.
 */
export function mapAssets(release: GitHubRelease): ResolvedRelease {
  const assets = release.assets ?? [];
  const find = (
    predicate: (asset: ReleaseAsset) => boolean,
  ): string | undefined => assets.find(predicate)?.browser_download_url;

  const isExt = (ext: string) => (a: ReleaseAsset) =>
    a.name.toLowerCase().endsWith(ext);

  const dmgs = assets.filter(isExt(".dmg"));
  // macOS: prefer an explicit arch token; if a build emits a single untagged
  // .dmg, treat it as Apple Silicon (the default target).
  const macArm =
    dmgs.find((a) => hasToken(a.name, ARM_TOKENS))?.browser_download_url ??
    (dmgs.length === 1 && !hasToken(dmgs[0].name, INTEL_TOKENS)
      ? dmgs[0].browser_download_url
      : undefined);
  const macIntel = dmgs.find((a) => hasToken(a.name, INTEL_TOKENS))
    ?.browser_download_url;

  const tag = release.tag_name ?? null;
  const version = tag ? tag.replace(/^(native-)?v/, "") : null;

  return {
    version,
    url: release.html_url ?? LATEST_RELEASE_URL,
    assets: {
      macArm,
      macIntel,
      // Electron ships a Setup .exe; the native app ships a zipped .exe.
      win: find(isExt(".exe")) ?? find((a) => isExt(".zip")(a) && a.name.toLowerCase().includes("windows")),
      linuxAppImage: find(isExt(".appimage")),
      linuxDeb: find(isExt(".deb")),
    },
  };
}

const FALLBACK: ResolvedRelease = {
  version: null,
  url: LATEST_RELEASE_URL,
  assets: {},
};

export interface ChangelogEntry {
  /** Display version, e.g. "0.2.0" (leading "v" stripped). */
  version: string;
  /** ISO date the release was published, or "" when absent. */
  date: string;
  /** Link to the release's own page. */
  url: string;
  /** Release-body lines, bullet/heading markers stripped, blanks dropped. */
  notes: string[];
}

export interface GitHubReleaseListItem extends GitHubRelease {
  name?: string;
  body?: string;
  draft?: boolean;
  prerelease?: boolean;
  published_at?: string;
}

/** Pure: turn a release's markdown body into flat display lines. Splits on
 * newlines, strips a leading list/heading marker, and drops blank lines. Also
 * drops what GitHub's generated notes add: the "What's Changed" heading, the
 * compare link, and each line's author and pull request. */
export function bodyToNotes(body: string | undefined): string[] {
  if (!body) return [];
  return body
    .split(/\r?\n/)
    .map((l) => l.replace(/^\s*(?:[-*+]|#{1,6}|\d+\.)\s+/, "").trim())
    .map((l) => l.replace(/ by @\S+ in https:\/\/\S+$/, "").replace(/^Native: (.)/, (_, c: string) => c.toUpperCase()))
    .filter((l) => l.length > 0 && !/^(What's Changed$|\*\*Full Changelog\*\*)/.test(l));
}

/** Pure mapper: GitHub releases-list JSON → changelog entries, newest first,
 * skipping drafts. Prereleases are kept (labeled by their own tag). */
export function mapReleases(list: GitHubReleaseListItem[]): ChangelogEntry[] {
  return list
    .filter((r) => !r.draft)
    .map((r) => ({
      version: (r.name || r.tag_name || "").replace(/^(Rigel )?(native )?(native-)?v?(?=\d)/i, "") || "untagged",
      date: r.published_at ? r.published_at.slice(0, 10) : "",
      url: r.html_url ?? RELEASES_URL,
      notes: bodyToNotes(r.body),
    }));
}

/**
 * Fetch published releases for the changelog. On ANY failure (network, non-200,
 * no releases yet) returns an empty list so the page renders its graceful
 * "watch GitHub releases" empty state. Newest first.
 */
export async function getReleases(): Promise<ChangelogEntry[]> {
  const token = import.meta.env.GITHUB_TOKEN;
  const headers: Record<string, string> = {
    Accept: "application/vnd.github+json",
    "User-Agent": "rigel-marketing-build",
  };
  if (token) headers.Authorization = `Bearer ${token}`;

  try {
    const res = await fetch(
      `https://api.github.com/repos/${REPO}/releases?per_page=30`,
      { headers },
    );
    if (!res.ok) return [];
    const json = (await res.json()) as GitHubReleaseListItem[];
    return Array.isArray(json) ? mapReleases(json) : [];
  } catch {
    return [];
  }
}

/**
 * Fetch the latest published release and resolve its assets. On ANY failure
 * (network error, non-200, no release yet) returns a safe fallback so the page
 * builds green with zero releases — every download link then points at the
 * GitHub releases page.
 */
/** Tag prefix of the native (GPUI) app's releases, which replace Electron's. */
export const NATIVE_TAG_PREFIX = "native-v";

/**
 * Pure: the release the download page offers. The newest published native
 * release wins; with none yet, the given Electron release (if any).
 */
export function pickDownloadRelease(
  releases: GitHubReleaseListItem[],
): GitHubReleaseListItem | undefined {
  return releases.find(
    (r) => !r.draft && (r.tag_name ?? "").startsWith(NATIVE_TAG_PREFIX),
  );
}

export async function getLatestRelease(): Promise<ResolvedRelease> {
  const token = import.meta.env.GITHUB_TOKEN;
  const headers: Record<string, string> = {
    Accept: "application/vnd.github+json",
    "User-Agent": "rigel-marketing-build",
  };
  if (token) headers.Authorization = `Bearer ${token}`;

  // Prefer the native app. A rebuild for a just-published native tag fetches
  // that tag directly (the list can lag a publish); otherwise the newest
  // published native release from the list. Electron's release is the
  // fallback until the first native one is published.
  const tag: string | undefined = import.meta.env.RIGEL_RELEASE_TAG;
  try {
    if (!tag?.startsWith(NATIVE_TAG_PREFIX)) {
      const list = await fetch(
        `https://api.github.com/repos/${REPO}/releases?per_page=30`,
        { headers },
      );
      if (list.ok) {
        const native = pickDownloadRelease(
          (await list.json()) as GitHubReleaseListItem[],
        );
        if (native) return mapAssets(native);
      }
    }
    const res = await fetch(releaseApiUrl(tag), {
      headers,
    });
    if (!res.ok) return FALLBACK;
    const json = (await res.json()) as GitHubRelease;
    return mapAssets(json);
  } catch {
    return FALLBACK;
  }
}
