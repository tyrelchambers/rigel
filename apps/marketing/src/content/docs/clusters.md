---
title: "Clusters"
description: "Connect a cluster, switch between several, or create a local one."
category: "Guides"
order: 13
icon: "lucide:network"
---

Rigel reads the clusters in your kubeconfig and shows one at a time. When you switch, every page and the chat switch with it.

**Where:** the cluster switcher at the top of the sidebar.

## Switch clusters

Open the switcher and pick one. You can give a cluster its own icon and pin the ones you use most.

## Connect a cluster

Choose **Add a cluster** in the switcher. You can:

* Connect one from Amazon EKS, Google GKE, Azure AKS or DigitalOcean. Rigel uses the provider's command-line tool, and tells you if a login has expired or a permission is missing.
* Import a kubeconfig file, for example from a server you set up yourself.

Rigel doesn't create clusters in the cloud.

## Create a local cluster

Rigel can create a k3d or kind cluster on your computer for testing. It needs Docker, and shows how to install anything that's missing.

You can delete local clusters that Rigel created. Removing any other cluster only takes it off the list.

## Show one namespace

Pick a namespace at the top of the window to filter every page to it.
