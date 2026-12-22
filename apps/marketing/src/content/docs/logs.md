---
title: "Logs"
description: "Follow logs from a workload or pod, filter them, and see why a container crashed."
category: "Guides"
order: 2
icon: "lucide:scroll-text"
---

The Logs page follows the output of a workload or a single pod. When a workload has several replicas, their lines are merged in time order. Rigel reads logs through `kubectl`, so you don't need a log server.

**Where:** **Logs** in the sidebar, or right-click a pod or workload and choose **View logs**.

## Choose what to follow

* **Source.** Search for a Deployment, StatefulSet, DaemonSet or pod in the list on the left.
* **Pod.** With several replicas, click a pod's name to see only its lines.
* **Container.** Pick one container in a pod that has more than one.
* **Time.** Show everything available, or the last 5 minutes or hour.
* **Lines.** Start with the last 200, 500 or 1,000 lines from each pod.

## Find something

* Filter by text, or turn on regular expressions for a pattern.
* Show only errors, or hide health-check requests.
* Click a line to expand it, or turn on wrapping for all of them.
* Copy what's visible, or download it as a `.log` file.

The view follows new lines until you scroll up.

## See why a container crashed

Switch to the previous instance to read the logs of the container that crashed, not the one that replaced it. This is the first place to look for a `CrashLoopBackOff`.

## Ask about a line

Right-click a line to send it to the chat, along with the lines around it.

## Limits

* Rigel keeps the last 5,000 lines of a stream.
* Pausing drops new lines instead of saving them for later.
* It shows what Kubernetes still has. It isn't a searchable archive of old logs.
