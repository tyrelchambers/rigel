#!/usr/bin/env bash
# Install what the native app needs to build on Ubuntu: GPUI's Linux backends
# (X11 + Wayland, wgpu/Vulkan renderer), the font stack and AppImage tools.
# Used by native-release.yml, native-cache.yml and native-check.yml.
set -euo pipefail
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  build-essential clang cmake pkg-config \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev \
  libx11-dev libx11-xcb-dev libxcb1-dev libxcb-xkb-dev libxcb-randr0-dev libxcb-xfixes0-dev \
  libfontconfig1-dev libfreetype-dev libzstd-dev libasound2-dev libssl-dev \
  desktop-file-utils file
