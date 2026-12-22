---
title: "Edit a deployment"
description: "Change replicas, images, resources and environment variables from a form."
category: "Guides"
order: 6
icon: "lucide:layers"
---

The form starts with the deployment's current settings. Rigel only sends the ones you change, and shows the exact `kubectl` commands before it runs them.

**Where:** **Deployments**, right-click a row and choose **Edit config…**.

## What you can change

* **Replicas.** How many copies run.
* **Image.** For each container.
* **CPU and memory.** Requests and limits for each container.
* **Environment variables.** Set a value, or read it from a key in an existing Secret or ConfigMap.
* **Image pull secrets.** Which registry logins the deployment uses.

For anything else, right-click the row and choose **Edit YAML…**.

## Pull from a private registry

A registry login isn't an environment variable. Add it under **Image pull secrets**, for example to pull a private image from `ghcr.io`. The Secret has to exist first. You can create one on the **Accounts** page.

## Good to know

* Clearing a CPU or memory field leaves the current value in place. To remove a limit, edit the YAML.
* Values that Kubernetes fills in, such as `POD_IP`, can be removed but not edited.
