---
title: "Assistant"
description: "Install the AI agent that watches your cluster and fixes problems while the app is closed."
category: "Guides"
order: 10
icon: "lucide:bot"
---

The assistant is an AI agent that runs in your cluster. It looks for problems every 30 seconds, finds the cause, and fixes what it can. It's optional, and nothing runs until you install it.

**Where:** **Assistant** in the sidebar.

## Before you install it

The assistant has full access to your cluster, including Secrets. What it reads while working on a problem is sent to the AI provider you chose, under your account. Install it only where you're comfortable with that.

## Install it

Open **Assistant** and follow the setup. It creates a Deployment, a service account with its permissions, its settings, and a Secret for your AI account.

## Cases

Each problem becomes a case. The assistant keeps everything it learns about the problem in that case, applies a fix, and checks later that it worked.

Cases that need an answer from you are listed first. For each one you can:

* **Go ahead** with the fix it suggests.
* **Investigate** it yourself with the chat.
* **Leave it alone**, if it isn't a problem.

## What it asks about first

These always wait for your approval, and no setting changes that:

* Deleting a volume, a volume claim or a database cluster
* Dropping or truncating a database table
* Deleting a namespace, a node or a custom resource definition
* Changing the assistant's own resources

It also asks when it isn't sure of a fix.

## Undo and pause

It saves a resource's manifest before each change. To go back, open **Activity**, find the change and revert it.

**Pause agent** stops it from working on problems. Scheduled digests still go out.

If it makes the same change to the same resource three times in an hour, it has to stop and look for another cause.

## Messages

Set up Matrix or Signal under **Notifications** to talk to it. You can ask what happened, approve a fix, or tell it to leave something alone.

You can also schedule a digest, which is a summary of the cluster, and [set up alerts](/docs/alerts).

## Memory

The **Memory** tab shows what it has learned about your cluster and what you've told it. If something looks wrong but is normal for you, tell it, and it will remember.

## Fix bugs in your code

When an app keeps logging the same error, the assistant can fix the source and open a pull request. Turn this on under **Settings** and check the repository Rigel suggests for each app.

* It needs a GitHub token, which you add on the [GitOps](/docs/gitops) page.
* It can run tests for Node projects.
* It doesn't change CI files, and it never merges.
* If it isn't confident in a fix, it tells you what it found and doesn't open a pull request.

## Uninstall it

Uninstall it from the **Assistant** page. This removes its deployment, permissions and token.
