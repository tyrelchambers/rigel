---
title: "Alerts"
description: "Get a message when a pod crashes, a node goes down or memory runs low."
category: "Guides"
order: 11
icon: "lucide:bell-ring"
---

An alert sends you a message when something you care about goes wrong. The [assistant](/docs/autonomous-agent) does the checking, so it has to be installed. You don't need Prometheus or Alertmanager.

**Where:** **Assistant**, on the **Notifications** tab.

## Create an alert

Add an alert and choose what to watch, or ask the chat: "Text me if a pod in default restarts more than 3 times in 5 minutes."

You can watch the whole cluster, a namespace, a workload, a pod, a database or a node.

## Conditions

* A pod is crash-looping, or was killed for running out of memory.
* A pod restarted more than a number of times.
* A pod has been pending for too long.
* A deployment has fewer replicas than it should.
* A node isn't ready.
* A node's CPU or memory is above a limit. This one needs Metrics Server or Prometheus in the cluster.

## Where messages go

Signal, Matrix, Discord, Slack or a webhook. Set up at least one before you create an alert.

## Repeat messages

Each alert has a cooldown. After it sends a message, it waits that long before it sends another.
