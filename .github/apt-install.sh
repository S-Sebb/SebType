#!/usr/bin/env bash
# Installs Ubuntu packages on a GitHub runner: .github/apt-install.sh PACKAGE...
# The runner's cloud apt mirrors (Azure, EC2) sometimes fail to resolve or stall (#142, #727), and
# apt-get update only warns then, so the install fails or hangs: cap timeouts, retry, and drop stalled
# cloud mirrors in favour of archive.ubuntu.com.
set -u
opts=(
  -o Acquire::http::Timeout=30
  -o Acquire::https::Timeout=30
  -o Acquire::Retries=3
  -o Acquire::ForceIPv4=true
)
for try in 1 2 3; do
  if timeout 180 sudo DEBIAN_FRONTEND=noninteractive apt-get "${opts[@]}" update -q &&
     timeout 180 sudo DEBIAN_FRONTEND=noninteractive apt-get "${opts[@]}" install -y "$@"; then
    exit 0
  fi
  if [[ -f /etc/apt/apt-mirrors.txt ]] && grep -qvE '(azure|ec2)\.archive\.ubuntu\.com' /etc/apt/apt-mirrors.txt; then
    sudo sed -i -E '/(azure|ec2)\.archive\.ubuntu\.com/d' /etc/apt/apt-mirrors.txt
  fi
  if [[ -f /etc/apt/sources.list.d/ubuntu.sources ]]; then
    sudo sed -i -E 's|https?://[a-z0-9.-]*(azure|ec2)\.archive\.ubuntu\.com|http://archive.ubuntu.com|g' /etc/apt/sources.list.d/ubuntu.sources
  fi
  sleep 10
done
exit 1
