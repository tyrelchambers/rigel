---
title: "App catalog"
description: "Install self-hosted apps from a form, keep them updated and remove them cleanly."
category: "Guides"
order: 12
icon: "lucide:package"
---

The catalog has self-hosted apps such as Nextcloud, Immich, Gitea and Supabase. You can [see them all here](/catalog). They run on your own cluster.

**Where:** **Apps** in the sidebar.

## Install an app

1. Pick an app.
2. Choose its namespace, hostname and storage. Defaults are filled in.
3. Choose how much CPU and memory it gets. Rigel compares that with what your nodes have free.
4. Check the manifests and confirm.

## Update an app

Rigel checks for new versions of the apps you've installed. It shows the release notes for every version in between, so you can look for breaking changes first.

If an app was already running before you used Rigel, you can link it to its catalog entry to get the same updates.

## Uninstall an app

Rigel lists everything that belongs to the app before it deletes anything. You can keep parts of it, such as the volume that holds your data.
