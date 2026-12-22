---
title: "Edit an ingress"
description: "Change hosts, paths, TLS and annotations from a form or as YAML."
category: "Guides"
order: 7
icon: "lucide:route"
---

Change how traffic reaches your services. You see the manifest before it's applied.

**Where:** **Ingresses**, right-click a row and choose **Edit…**.

## What you can change

* **Ingress class**, such as `nginx`.
* **Rules.** Each one sends a host and path to a service and port. Leave the host empty to match any host.
* **TLS.** Which hosts use which certificate Secret.
* **Annotations**, such as `cert-manager.io/cluster-issuer`.

## Form or YAML

Switch to YAML for anything the form doesn't cover, such as a default backend. Switching back to the form rebuilds the YAML from the form's fields, so make those edits last.

The name and namespace can't be changed. To rename an ingress, create a new one and delete the old one.
