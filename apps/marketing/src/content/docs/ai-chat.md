---
title: "Chat"
description: "Ask about your cluster and approve the fixes it suggests."
category: "Guides"
order: 9
icon: "lucide:message-square-text"
---

Ask a question in plain English, such as "why is this pod restarting?" or "what's using the most memory?". The chat reads what it needs from your cluster and explains what it found.

**Where:** the panel on the right of the window. Click **Show chat** in the status bar if it's hidden.

## Set it up

The chat uses your own account with Claude, Codex, Gemini or OpenCode, through that provider's command-line tool. Install the tool and sign in, then choose the provider and model in Rigel.

## Approve a fix

The chat can read from your cluster by itself, but it can't change anything. When it suggests a fix, you get a button. Click it to see the exact command, and confirm to run it.

It can suggest restarting, scaling or rolling back a workload, changing its image, resources or environment variables, draining a node, applying a manifest, and more.

## Give it context

* Type `@` to mention a pod, deployment, service or other resource.
* Right-click a resource, an event or a log line and send it to the chat.
* Type `/` to see the commands.

## Have it keep watching

Ask it to keep an eye on something, such as a rollout, and it checks again later and tells you how it went. This needs the app to be open. To have something watch all the time, install the [assistant](/docs/autonomous-agent).

## What gets sent

Your question and whatever the chat reads to answer it go to the provider you chose.
