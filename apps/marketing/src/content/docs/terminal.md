---
title: "Terminal"
description: "Run kubectl, Helm and other commands without leaving Rigel."
category: "Guides"
order: 4
icon: "lucide:square-terminal"
---

The terminal opens at the bottom of the window. It's your computer's own shell, so `kubectl` and `helm` use the same kubeconfig as Rigel.

**Where:** press **Ctrl + `** or click **Terminal** in the status bar.

## Using it

* Drag its top edge to resize it.
* Open more tabs for more shells.
* Hiding the terminal doesn't end the session. Your command keeps running, and the output is there when you open it again.
* If a shell exits, click **Restart shell**.

## Pod and node shells

Shells you open in a pod or on a node appear as tabs here too. If a pod's image has no shell, Rigel offers a debug container instead.

## Commands run directly

There's no confirmation step in the terminal. Whatever you type runs with your own kubeconfig's permissions.
