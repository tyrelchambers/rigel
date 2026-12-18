# Catalog app upgrades

<!-- Generated from install.upgrade in packages/catalog/catalog.json. Edit the catalog, then run:
     bun run packages/catalog/src/generateUpgradeDocs.ts -->

How each catalog app moves to a newer version. Each entry keeps only rules that rarely change; read the upstream release notes for the specific jump (Rigel shows them in the update confirm sheet).

| Strategy | What an update does |
| --- | --- |
| Image swap | Change the tag; migrations run on start. |
| Image swap + migrate step | Change the tag and run the listed migrate Job or command. |
| Stepped | Hop through the listed versions instead of jumping straight to the newest. |
| Helm chart | `helm upgrade`, with the chart-specific notes below. |
| Manual | Hand steps; Rigel links here instead of offering one-click update. |

| App | Strategy | Backup | Rollback by tag | Verified |
| --- | --- | --- | --- | --- |
| [Adminer](#adminer) | Image swap | — | — | 2026-12-17 |
| [AFFiNE](#affine) | Image swap + migrate step | required | — | 2026-12-17 |
| [Audiobookshelf](#audiobookshelf) | Image swap | recommended | — | 2026-12-17 |
| [Authentik](#authentik) | Stepped | required | no | 2026-12-17 |
| [Baserow](#baserow) | Image swap | recommended | — | 2026-12-17 |
| [CloudBeaver](#cloudbeaver) | Image swap | recommended | no | 2026-12-17 |
| [code-server](#code-server) | Image swap | — | — | 2026-12-17 |
| [Coder](#coder) | Stepped | required | no | 2026-12-17 |
| [Directus](#directus) | Image swap | recommended | — | 2026-12-17 |
| [Docker Registry](#docker-registry) | Manual | recommended | — | 2026-12-17 |
| [Excalidraw](#excalidraw) | Image swap | — | — | 2026-12-17 |
| [FreshRSS](#freshrss) | Image swap | recommended | — | 2026-12-17 |
| [Ghost](#ghost) | Image swap | required | no | 2026-12-18 |
| [Gitea](#gitea) | Image swap | recommended | no | 2026-12-17 |
| [GitLab CE](#gitlab) | Stepped | required | no | 2026-12-17 |
| [Harbor](#harbor) | Helm chart | required | no | 2026-12-17 |
| [Homepage](#homepage) | Image swap | — | — | 2026-12-17 |
| [Hoppscotch](#hoppscotch) | Image swap + migrate step | recommended | — | 2026-12-17 |
| [Immich](#immich) | Image swap | required | no | 2026-12-17 |
| [Infisical](#infisical) | Image swap | required | no | 2026-12-17 |
| [IT-Tools](#it-tools) | Image swap | — | — | 2026-12-17 |
| [Jellyfin](#jellyfin) | Manual | required | no | 2026-12-17 |
| [JupyterHub](#jupyterhub) | Image swap + migrate step | required | — | 2026-12-17 |
| [Linkwarden](#linkwarden) | Image swap | recommended | — | 2026-12-17 |
| [Memos](#memos) | Stepped | required | no | 2026-12-17 |
| [Metabase](#metabase) | Image swap | required | no | 2026-12-17 |
| [MinIO](#minio) | Manual | required | — | 2026-12-17 |
| [n8n](#n8n) | Stepped | required | no | 2026-12-17 |
| [Navidrome](#navidrome) | Image swap | recommended | no | 2026-12-17 |
| [Nextcloud](#nextcloud) | Stepped | required | no | 2026-12-17 |
| [ntfy](#ntfy) | Image swap | recommended | no | 2026-12-17 |
| [Open WebUI](#open-webui) | Image swap | required | no | 2026-12-17 |
| [Opengist](#opengist) | Image swap | recommended | — | 2026-12-17 |
| [Outline](#outline) | Image swap + migrate step | recommended | — | 2026-12-17 |
| [Paperless-ngx](#paperless-ngx) | Manual | required | no | 2026-12-17 |
| [Penpot](#penpot) | Stepped | required | no | 2026-12-17 |
| [Plane](#plane) | Helm chart | required | no | 2026-12-17 |
| [Plausible](#plausible) | Manual | required | no | 2026-12-17 |
| [Portainer](#portainer) | Image swap | recommended | no | 2026-12-17 |
| [PostHog](#posthog) | Manual | required | — | 2026-12-17 |
| [Postiz](#postiz) | Image swap | required | — | 2026-12-18 |
| [Redmine](#redmine) | Image swap | recommended | — | 2026-12-17 |
| [Retool](#retool) | Stepped | required | no | 2026-12-17 |
| [Sentry](#sentry) | Stepped | required | no | 2026-12-17 |
| [SigNoz](#signoz) | Stepped | required | no | 2026-12-17 |
| [SonarQube](#sonarqube) | Image swap + migrate step | required | no | 2026-12-17 |
| [Stirling-PDF](#stirling-pdf) | Image swap | required | no | 2026-12-17 |
| [Supabase](#supabase) | Manual | required | no | 2026-12-17 |
| [Twenty](#twenty) | Image swap + migrate step | required | no | 2026-12-17 |
| [Unleash](#unleash) | Image swap | recommended | no | 2026-12-17 |
| [Uptime Kuma](#uptime-kuma) | Manual | required | no | 2026-12-17 |
| [Vaultwarden](#vaultwarden) | Image swap | recommended | no | 2026-12-17 |
| [Verdaccio](#verdaccio) | Manual | recommended | — | 2026-12-17 |
| [Vikunja](#vikunja) | Image swap | recommended | — | 2026-12-17 |
| [Weblate](#weblate) | Helm chart | required | — | 2026-12-17 |
| [Windmill](#windmill) | Image swap | recommended | — | 2026-12-17 |
| [Woodpecker CI](#woodpecker) | Image swap | recommended | — | 2026-12-17 |
| [Zammad](#zammad) | Manual | required | no | 2026-12-17 |

<a id="adminer"></a>
## Adminer

**Image swap.** Stateless; nothing to migrate.

[Upstream upgrade docs](https://www.adminer.org) · verified 2026-12-17

<a id="affine"></a>
## AFFiNE

**Image swap + migrate step.** Run the predeploy migrate Job with the new tag before the server rolls. Read the target release's notes; never follow latest blindly.

- Recreate the `migrate` Job with the new tag before the app rolls
- Backup: required
- From 0.27: The server only syncs with clients 0.26 or newer; update clients first. 0.27.4 moves data and config paths.

[Upstream upgrade docs](https://docs.affine.pro/self-host-affine/install/upgrade) · verified 2026-12-17

<a id="audiobookshelf"></a>
## Audiobookshelf

**Image swap.** Database migrations run on start. Back up /config and /metadata first.

- Backup: recommended

[Upstream upgrade docs](https://www.audiobookshelf.org/docs) · verified 2026-12-17

<a id="authentik"></a>
## Authentik

**Stepped.** Releases can't be skipped: go to the latest patch of each release line in turn. Server, worker and outposts must run the same version.

- Steps: One minor version at a time.
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 2025.10: Redis is no longer used.
- From 2026.8: Forwarded headers are only trusted from AUTHENTIK_LISTEN__TRUSTED_PROXY_CIDRS.

[Upstream upgrade docs](https://docs.goauthentik.io/install-config/upgrade/) · verified 2026-12-17

<a id="baserow"></a>
## Baserow

**Image swap.** The all-in-one image migrates on start, and direct jumps are supported. Back up the data volume and keep the old tag until the new one is verified.

- Backup: recommended

[Upstream upgrade docs](https://baserow.io/docs/installation/install-with-docker) · verified 2026-12-17

<a id="cloudbeaver"></a>
## CloudBeaver

**Image swap.** The server upgrades its workspace on start. Back up the workspace volume; restoring means a fresh install on the old version.

- Backup: recommended; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://dbeaver.com/docs/cloudbeaver/Server-Backup-and-Rollback/) · verified 2026-12-17

<a id="code-server"></a>
## code-server

**Image swap.** Nothing to migrate; the home volume persists across versions.

[Upstream upgrade docs](https://coder.com/docs/code-server/upgrade) · verified 2026-12-17

<a id="coder"></a>
## Coder

**Stepped.** Step through extended-support releases (such as 2.34) on long jumps. Stop old replicas first and run one replica until migrations commit. No rollback.

- Steps: Stop at 2.34 on the way up.
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 2.40: coderd won't start while removed CODER_AIBRIDGE_* or --hide-ai-tasks options are set.

[Upstream upgrade docs](https://coder.com/docs/install/upgrade) · verified 2026-12-17

<a id="directus"></a>
## Directus

**Image swap.** The official image migrates during boot.

- Backup: recommended
- From 12.4.0: Skip 12.4.0; use 12.4.1 or later.

[Upstream upgrade docs](https://directus.io/docs/self-hosting/upgrading) · verified 2026-12-17

<a id="docker-registry"></a>
## Docker Registry

**Manual.** Version 3 moves the config file to /etc/distribution/config.yml and drops the oss and swift storage drivers. Blob storage keeps its layout.

- Backup: recommended

[Upstream upgrade docs](https://distribution.github.io/distribution/) · verified 2026-12-17

<a id="excalidraw"></a>
## Excalidraw

**Image swap.** Stateless: drawings live in the browser. Upstream only maintains the latest tag, so pin by digest and update when the digest changes.

[Upstream upgrade docs](https://github.com/excalidraw/excalidraw) · verified 2026-12-17

<a id="freshrss"></a>
## FreshRSS

**Image swap.** Schema updates apply automatically after the new version starts. Back up the data and extensions volume first.

- Backup: recommended

[Upstream upgrade docs](https://freshrss.github.io/FreshRSS/en/admins/04_Updating.html) · verified 2026-12-17

<a id="ghost"></a>
## Ghost

**Image swap.** Migrations run when Ghost starts. Stay on the latest 5.x before moving to 6.

- Needs `mysql` 8 or newer: Required from Ghost 6.
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 6.0: MySQL 8 only. Installs from before Dec 2026 run 5.x on SQLite and can't update in place: export content from Ghost admin, install this entry fresh, then import.

[Upstream upgrade docs](https://docs.ghost.org/update-major-version) · verified 2026-12-18

<a id="gitea"></a>
## Gitea

**Image swap.** Gitea migrates its database on every start; the first start after a big jump can take a while. Versions jumped from 1.x to 28.x at 28.0, so the next release after 1.27 is 28.0.

- Backup: recommended; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.gitea.com/upgrade/upgrade-from-gitea) · verified 2026-12-17

<a id="gitlab"></a>
## GitLab CE

**Stepped.** GitLab has required upgrade stops; batched background migrations must finish at each before moving on. Migrations aren't reversible.

- Steps: Stop at 10.2, then 10.5, then 10.8 on the way up.
- Needs `postgres` 17 or newer
- Needs `redis` 7 or newer
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.gitlab.com/update/upgrade_paths) · verified 2026-12-17

<a id="harbor"></a>
## Harbor

**Helm chart.** The core migrates its database during helm upgrade. helm rollback isn't supported because the schema can't be downgraded.

- Backup: required; rolling back the tag isn't enough, restore the backup
- From 2.16: Internal Postgres moves to 18 and Redis is replaced by Valkey.

[Upstream upgrade docs](https://goharbor.io/docs/administration/upgrade/helm-upgrade/) · verified 2026-12-17

<a id="homepage"></a>
## Homepage

**Image swap.** No database; configuration is YAML files. Back up the config directory.

- From 2.0: Adds optional built-in auth (HOMEPAGE_AUTH_* env vars).

[Upstream upgrade docs](https://gethomepage.dev/installation/k8s/) · verified 2026-12-17

<a id="hoppscotch"></a>
## Hoppscotch

**Image swap + migrate step.** Major upgrades need `pnpm exec prisma migrate deploy` in the backend container; minor ones may not.

- Run after the app rolls: `pnpm exec prisma migrate deploy`
- Backup: recommended

[Upstream upgrade docs](https://docs.hoppscotch.io/documentation/self-host/community-edition/deploy-and-upgrade) · verified 2026-12-17

<a id="immich"></a>
## Immich

**Image swap.** Migrations run on start and reindexing can take a while. The server and machine-learning images must always run the same version, and the mobile app must match the server's major version.

- Move together: `ghcr.io/immich-app/immich-server`, `ghcr.io/immich-app/immich-machine-learning`
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 3.0: Removes deprecated machine-learning env vars and needs an x86-64-v2 CPU. Update mobile clients first.

[Upstream upgrade docs](https://docs.immich.app/install/upgrading) · verified 2026-12-17

<a id="infisical"></a>
## Infisical

**Image swap.** Migrations run on start; a failed migration halts the rollout. Upstream asks you to read the notes for every release between current and target.

- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://infisical.com/docs/self-hosting/guides/upgrading-infisical) · verified 2026-12-17

<a id="it-tools"></a>
## IT-Tools

**Image swap.** Stateless static app; nothing to migrate.

[Upstream upgrade docs](https://github.com/CorentinTh/it-tools) · verified 2026-12-17

<a id="jellyfin"></a>
## Jellyfin

**Manual.** 12.x rewrites the database on first start and can't be undone. Remove third-party plugins first and don't stop the server mid-migration.

- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://jellyfin.org/docs/general/administration/upgrading) · verified 2026-12-17

<a id="jupyterhub"></a>
## JupyterHub

**Image swap + migrate step.** Hub database upgrades don't run by themselves: run `jupyterhub upgrade-db` with the new image before starting it, or set c.JupyterHub.upgrade_db = True.

- Run before the app rolls: `jupyterhub upgrade-db`
- Backup: required
- From 6.0: Restricts named-server names, changes spawner options, removes statsd metrics.

[Upstream upgrade docs](https://jupyterhub.readthedocs.io/en/latest/howto/upgrading.html) · verified 2026-12-17

<a id="linkwarden"></a>
## Linkwarden

**Image swap.** Database migrations run on start.

- Backup: recommended

[Upstream upgrade docs](https://docs.linkwarden.app/self-hosting/installation) · verified 2026-12-17

<a id="memos"></a>
## Memos

**Stepped.** Migrations run on start and can't be undone. From 0.22 to 0.30, go to 0.31.0 and start it once before moving on. Versions switched to calendar numbering (26.x) after 0.31.

- Steps: Stop at 0.31.0 on the way up.
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 0.30: An empty MEMOS_INSTANCE_URL now means private mode.

[Upstream upgrade docs](https://usememos.com/docs/operations/upgrade) · verified 2026-12-17

<a id="metabase"></a>
## Metabase

**Image swap.** Migrations run on start. Only versions older than 40 must step through 40 first; otherwise take the latest minor of the target major.

- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://www.metabase.com/docs/latest/installation-and-operation/upgrading-metabase) · verified 2026-12-17

<a id="minio"></a>
## MinIO

**Manual.** Upstream no longer publishes community images. There is nothing to upgrade to; mirror the buckets (mc mirror) to a replacement store.

- Backup: required

[Upstream upgrade docs](https://github.com/minio/minio) · verified 2026-12-17

<a id="n8n"></a>
## n8n

**Stepped.** Migrations run on start. Before 3.x, reach the latest 2.x and run Settings > Migration Report there.

- Steps: Stop at 2.50 on the way up.
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 3.0: binaryData renamed to storage and several env vars removed; see the v3 breaking-changes page.

[Upstream upgrade docs](https://docs.n8n.io/hosting/installation/updating/) · verified 2026-12-17

<a id="navidrome"></a>
## Navidrome

**Image swap.** Migrations run on start and can't be undone.

- Backup: recommended; rolling back the tag isn't enough, restore the backup
- From 0.64: Re-encodes every internal ID; Subsonic clients that cache IDs must re-sync.

[Upstream upgrade docs](https://www.navidrome.org/docs/installation/) · verified 2026-12-17

<a id="nextcloud"></a>
## Nextcloud

**Stepped.** Nextcloud can't skip a major: move one major at a time, each to its latest point release. The image runs occ upgrade on start; afterwards run occ db:add-missing-indices.

- Steps: One major version at a time.
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.nextcloud.com/server/stable/admin_manual/maintenance/upgrade.html) · verified 2026-12-17

<a id="ntfy"></a>
## ntfy

**Image swap.** Migrations run on start. Since 2.32 an older ntfy refuses to start on a database a newer one has migrated.

- Backup: recommended; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.ntfy.sh/releases/) · verified 2026-12-17

<a id="open-webui"></a>
## Open WebUI

**Image swap.** Migrations run on start and can't be undone by rolling back the image; restore the backup instead. Run a single replica while migrating.

- Backup: required; rolling back the tag isn't enough, restore the backup
- From 0.13.5: Moves messages into a new table; the migration can be long on large instances.

[Upstream upgrade docs](https://docs.openwebui.com/getting-started/updating) · verified 2026-12-17

<a id="opengist"></a>
## Opengist

**Image swap.** Migrations run on start. Back up the data volume (repositories and database).

- Backup: recommended

[Upstream upgrade docs](https://github.com/thomiceli/opengist) · verified 2026-12-17

<a id="outline"></a>
## Outline

**Image swap + migrate step.** Outline migrates on start, so the migrate Job is optional, but it must use the same tag as the app if it runs.

- Recreate the `migrate` Job with the new tag before the app rolls
- Backup: recommended

[Upstream upgrade docs](https://docs.getoutline.com/s/hosting/doc/docker-7pfeLP5a8t) · verified 2026-12-17

<a id="paperless-ngx"></a>
## Paperless-ngx

**Manual.** Version 3 can only be reached from 2.20.15 and needs PAPERLESS_SECRET_KEY plus renamed OCR settings. Migrations run on start.

- Steps: Stop at 2.20.15 on the way up.
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.paperless-ngx.com/migration-v3/) · verified 2026-12-17

<a id="penpot"></a>
## Penpot

**Stepped.** Backend, frontend and exporter must share a tag. When several versions behind, step one minor at a time.

- Steps: One minor version at a time.
- Move together: `penpotapp/backend`, `penpotapp/frontend`, `penpotapp/exporter`
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 2.19: Adds a required admin-console service and a file-data migration.

[Upstream upgrade docs](https://help.penpot.app/technical-guide/getting-started/) · verified 2026-12-17

<a id="plane"></a>
## Plane

**Helm chart.** The chart's migrator Job must finish; upgrade with --wait --wait-for-jobs. helm rollback doesn't undo database changes.

- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://developers.plane.so/self-hosting/methods/kubernetes) · verified 2026-12-17

<a id="plausible"></a>
## Plausible

**Manual.** ClickHouse must be upgraded before Plausible 3. Go 2.1.5, then 3.0.1 (not 3.0.0), then latest.

- Steps: Stop at 2.1.5, then 3.0.1 on the way up.
- Needs `clickhouse/clickhouse-server` 24.12 or newer: Also set CLICKHOUSE_SKIP_USER_SETUP=1.
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://github.com/plausible/community-edition) · verified 2026-12-17

<a id="portainer"></a>
## Portainer

**Image swap.** Portainer migrates its internal database on start. Any Portainer agents should be updated to the same version.

- Backup: recommended; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.portainer.io/start/upgrade) · verified 2026-12-17

<a id="posthog"></a>
## PostHog

**Manual.** PostHog no longer supports Kubernetes and the chart is unmaintained. Back up and migrate off rather than upgrading.

- Backup: required

[Upstream upgrade docs](https://posthog.com/blog/sunsetting-helm-support-posthog) · verified 2026-12-17

<a id="postiz"></a>
## Postiz

**Image swap.** Migrations run when the app starts. Temporal runs beside it on the same Postgres.

- Needs `temporalio/auto-setup` 1.28 or newer: Required from Postiz 2.12. Installs from before Dec 2026 lack it: apply the catalog's temporal ConfigMap, Service and Deployment and set TEMPORAL_ADDRESS first.
- Backup: required

[Upstream upgrade docs](https://docs.postiz.com/installation/migration) · verified 2026-12-18

<a id="redmine"></a>
## Redmine

**Image swap.** The official image runs rake db:migrate on start. Plugins only migrate when REDMINE_PLUGINS_MIGRATE is set.

- Backup: recommended
- From 7.0: Moves to Rails 8; check plugins for compatibility.

[Upstream upgrade docs](https://www.redmine.org/projects/redmine/wiki/RedmineUpgrade) · verified 2026-12-17

<a id="retool"></a>
## Retool

**Stepped.** Move through each stable release. From 4.33 a blocking permissions migration runs at start and can take an hour or more.

- Steps: One minor version at a time.
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.retool.com/self-hosted/self-managed/guides/upgrade/4x/upgrade-helm) · verified 2026-12-17

<a id="sentry"></a>
## Sentry

**Stepped.** Upgrade one chart major at a time and read each major's notes. The chart runs migrations as Helm hooks, so never use --no-hooks.

- Steps: One major version at a time.
- Backup: required; rolling back the tag isn't enough, restore the backup
- From 34: Needs ClickHouse 25.8.16 or newer and runs pods as UID 999 (chown the volumes).
- From 36: Kafka moves to KRaft; snapshot Kafka volumes first.

[Upstream upgrade docs](https://github.com/sentry-kubernetes/charts/blob/develop/CHANGELOG.md) · verified 2026-12-17

<a id="signoz"></a>
## SigNoz

**Stepped.** Required SigNoz app stops from here: 0.131, 0.135, then 0.152 (chart 1.0.0). Check upstream's upgrade path tool when more than one release behind.

- Backup: required; rolling back the tag isn't enough, restore the backup
- From 0.131: ClickHouse must reach 25.12.5.
- From 1.0.0: Chart 1.0.0 moves values keys; plan downtime.

[Upstream upgrade docs](https://signoz.io/docs/operate/migration/upgrade-standard/) · verified 2026-12-17

<a id="sonarqube"></a>
## SonarQube

**Image swap + migrate step.** After the new version starts, finish the database upgrade at /setup or with POST /api/system/migrate_db. Updates within the same year are direct; check upstream's path tool across years.

- Run after the app rolls: `POST /api/system/migrate_db`
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.sonarsource.com/sonarqube-community-build/server-update-and-maintenance/update/determine-path) · verified 2026-12-17

<a id="stirling-pdf"></a>
## Stirling-PDF

**Image swap.** Its built-in database migrates on start. Back up /configs, including the credential encryption key; running an older version on migrated data is unsafe.

- Backup: required; rolling back the tag isn't enough, restore the backup
- From 3.0: The admin portal moved from /portal to /processor.

[Upstream upgrade docs](https://docs.stirlingpdf.com) · verified 2026-12-17

<a id="supabase"></a>
## Supabase

**Manual.** Supabase ships as one tested set of images per release; move all services together, never one container. Stay on Postgres 15 unless you run the 15 to 17 upgrade script.

- Needs `supabase/postgres`: Postgres 17 needs pg_upgrade; data isn't compatible.
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://supabase.com/docs/guides/self-hosting/updating) · verified 2026-12-17

<a id="twenty"></a>
## Twenty

**Image swap + migrate step.** Server, worker and the migrate Job must all use the same tag. Upstream says jumps are direct from 1.23 on, but in practice hop one minor at a time and check `yarn command:prod upgrade:status` after each. The full upgrade command is `yarn command:prod upgrade`; `database:migrate:prod` only covers core tables.

- Steps: One minor version at a time.
- Recreate the `migrate` Job with the new tag before the app rolls
- Needs `postgres` 15 or newer
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.twenty.com/developers/self-host/capabilities/upgrade-guide) · verified 2026-12-17

<a id="unleash"></a>
## Unleash

**Image swap.** Migrations run on start. Needs Postgres 15 or newer.

- Backup: recommended; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://docs.getunleash.io/deploy/upgrading-unleash) · verified 2026-12-17

<a id="uptime-kuma"></a>
## Uptime Kuma

**Manual.** The 1 to 2 migration can take hours and must not be interrupted; relax liveness probes while it runs. No downgrade.

- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://github.com/louislam/uptime-kuma/wiki/Migration-From-v1-To-v2) · verified 2026-12-17

<a id="vaultwarden"></a>
## Vaultwarden

**Image swap.** Migrations run on start. Back up /data (database, keys, attachments) first; downgrades after a migration aren't supported.

- Backup: recommended; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://github.com/dani-garcia/vaultwarden/wiki) · verified 2026-12-17

<a id="verdaccio"></a>
## Verdaccio

**Manual.** Version 7 changes the config file, .npmrc auth entries and middleware plugins; rewrite the config before moving.

- Backup: recommended

[Upstream upgrade docs](https://verdaccio.org/docs/migration) · verified 2026-12-17

<a id="vikunja"></a>
## Vikunja

**Image swap.** Migrations run on start.

- Backup: recommended
- From 2.4: New v2 API (v1 deprecated), API tokens hashed at rest.

[Upstream upgrade docs](https://vikunja.io/docs/installing/#updating) · verified 2026-12-17

<a id="weblate"></a>
## Weblate

**Helm chart.** Migrations run on start. Empty the Celery queues before upgrading. Direct upgrades are supported from 5.10 or the previous calendar year.

- Backup: required

[Upstream upgrade docs](https://docs.weblate.org/en/latest/admin/upgrade.html) · verified 2026-12-17

<a id="windmill"></a>
## Windmill

**Image swap.** The server migrates on start. Server and workers use the same image and must match. Staying on Postgres 16 is supported; moving to 18 needs a dump and restore.

- Backup: recommended

[Upstream upgrade docs](https://www.windmill.dev/docs/advanced/self_host) · verified 2026-12-17

<a id="woodpecker"></a>
## Woodpecker CI

**Image swap.** The server migrates its database on start. Update the server and agent together to the same version.

- Move together: `woodpeckerci/woodpecker-server`, `woodpeckerci/woodpecker-agent`
- Backup: recommended

[Upstream upgrade docs](https://woodpecker-ci.org/docs/migrations) · verified 2026-12-17

<a id="zammad"></a>
## Zammad

**Manual.** Step chart majors in order, each with hand steps: 17 replaces Postgres (dump and restore), 18 needs the ECK operator, 19 replaces MinIO.

- Steps: One major version at a time.
- Backup: required; rolling back the tag isn't enough, restore the backup

[Upstream upgrade docs](https://github.com/zammad/zammad-helm/blob/main/zammad/README.md) · verified 2026-12-17
