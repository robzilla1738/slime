#!/usr/bin/env bash
# Installed CLI commands find these sources relative to share/slime.
set -euo pipefail
data="${1:?expected share/slime directory}"
shopt -s nullglob
for dir in runtime/slime-rt-{c,native,io,tasks,record,checkpoint,store,app,tls}; do
  mkdir -p "$data/$dir"
  cp "$dir"/*.{h,c,hpp} "$data/$dir/"
done

clap=runtime/slime-rt-clap
mkdir -p "$data/$clap" "$data/skills/slime" "$data/contracts"
cp "$clap"/{slime_clap_shim.c,slime_clap_hotswap.h,LICENSE.clap} "$data/$clap/"
cp -R "$clap/include" "$data/$clap/"
cp skills/slime/SKILL.md "$data/skills/slime/"
cp contracts/v007_ops.toml "$data/contracts/"
