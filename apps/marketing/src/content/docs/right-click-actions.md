---
title: "Right-click menus"
description: "Restart, edit, compare or ask about a resource from its row."
category: "Guides"
order: 8
icon: "lucide:mouse-pointer-click"
---

Right-click a row in any list to see what you can do with that resource. Actions that change the cluster show the command and ask you to confirm.

## Common actions

* **Ask Rigel** sends the resource to the chat.
* **View YAML…** and **Edit YAML…** open its manifest.
* **Compare with…** shows a diff against another resource.
* **View logs** opens the Logs page for a pod or workload.

## By type

* **Deployments:** restart, scale, roll back, pause a rollout, edit the config, or move to another namespace.
* **CronJobs:** run now, suspend or resume.
* **Nodes:** cordon, drain, or open a shell.
* **Namespaces:** show only this one across the app.

Deleting and draining are marked in red.

## Move a deployment to another namespace

Kubernetes can't move a resource between namespaces, so it has to be recreated. Rigel hands this to the chat, which copies the deployment and what it depends on, checks that the new one is healthy, and then offers to delete the original. You confirm each step.

Data in volumes doesn't move with it. A new volume claim starts empty, so copy the data first.
