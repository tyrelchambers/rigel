---
title: "GitOps"
description: "Deploy manifests from a GitHub repository, and fix them with pull requests."
category: "Guides"
order: 3
icon: "lucide:git-branch"
---

Connect a GitHub repository and Rigel applies the manifests in it to your cluster. You see a diff before each sync, and a sync only happens when you press the button.

**Where:** **GitOps** in the sidebar.

## Connect GitHub

The first time you add a repository, Rigel asks for a GitHub personal access token. It needs the `repo` scope, which covers cloning, pushing and opening pull requests.

The token is saved as a Secret called `rigel-github` in your cluster.

## Add a repository

1. Click **Add repo** and pick one of your repositories.
2. Choose the branch.
3. Browse to a folder of manifests and add it. You can add several folders from the same repository, and each one syncs separately.

## Sync a folder

Click **Sync now**. Rigel clones the branch and shows what would change in the cluster. Nothing is applied until you confirm.

After a sync, Rigel marks the resources with the repository and folder they came from.

## Link something that's already running

If a deployment is already running, you can link it to the folder that holds its manifests. Linking doesn't redeploy it. It lets Rigel find the right files later.

## Fix a manifest with a pull request

When a linked app has a problem, the chat can suggest a change to its manifest. You see the diff, then Rigel opens a pull request. Merge it on GitHub and sync the folder to roll it out.

You can also edit a folder's files in Rigel and open a pull request yourself.

## Limits

* Only GitHub is supported.
* There's no automatic sync when you push.
* If you delete a manifest from the repository, its resource stays in the cluster until you remove it.
* Every folder in a repository uses the same branch.
