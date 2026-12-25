#!/usr/bin/env bash
# What building MaaX needs on Debian and Ubuntu.
set -euo pipefail
sudo apt-get update -qq
sudo apt-get install -y -qq pkg-config clang libssl-dev libdbus-1-dev libpipewire-0.3-dev \
    libxcb1-dev libxcb-randr0-dev libxcb-shm0-dev libxkbcommon-dev libwayland-dev \
    libegl1-mesa-dev libgbm-dev
