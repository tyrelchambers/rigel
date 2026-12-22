---
title: "Getting started"
description: "Install Rigel and connect it to your cluster."
category: "Get started"
order: 1
icon: "lucide:rocket"
---

Rigel is a desktop app. It runs on your computer and connects straight to your cluster, so there's nothing to install on the cluster itself.

## What you need

* A computer running macOS, Windows or Linux.
* `kubectl`, and a kubeconfig that can reach your cluster. If `kubectl get nodes` works in your terminal, Rigel will work too.
* An account with Claude, Codex, Gemini or OpenCode, if you want to use the AI features. Everything else works without one.

If you don't have a cluster yet, Rigel can [create a local one](/docs/clusters#create-a-local-cluster) for you.

## Set it up

1. [Download Rigel](/download) and open it.
2. Rigel reads the clusters in your kubeconfig. Pick one from the cluster switcher at the top of the sidebar.
3. Open **Overview** to see what's running and whether anything needs attention.

## Where to go next

* [Ask the chat](/docs/ai-chat) about something in your cluster.
* [Install the assistant](/docs/autonomous-agent), which keeps watching when the app is closed.
* [Install an app](/docs/app-catalog) from the catalog.
