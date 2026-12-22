---
title: "Apply YAML"
description: "Paste or upload a manifest, check it, and apply it to your cluster."
category: "Guides"
order: 5
icon: "lucide:file-code"
---

Use this for a one-off resource, such as a ConfigMap or a test deployment, when you already have the YAML.

**Where:** **Apply YAML** in the sidebar.

## Apply a manifest

1. Paste the YAML, or click **Upload** to open a file. You can include several resources, separated by `---`.
2. Click **Validate**. Your cluster checks the manifest without saving anything, and Rigel lists what would be created or shows the error.
3. Click **Apply…**, check the resources, and confirm.

Applying a manifest for something that already exists updates it.

## Undo

Rigel can remove what an apply created for up to 14 days afterwards.

## Namespaces

Each resource goes to the namespace in its own `metadata.namespace`. If that's missing, `kubectl` uses the current one, so set it when it matters.
