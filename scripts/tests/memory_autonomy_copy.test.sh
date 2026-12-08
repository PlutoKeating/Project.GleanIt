#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."

files=(
  README.md
  docs/USER_SCENARIOS.md
  docs/GOVERNANCE_SURFACE.md
  website/app/routes/docs/in-host/i18n.ts
  packages/harness-enhancers/claude-code-plugin/README.md
  packages/harness-enhancers/opencode-plugin/README.md
  packages/harness-enhancers/dsh-bundle/README.md
  surfaces/web/src/views/self.ts
  surfaces/linux/src/pages/self_page.rs
)

forbidden=(
  "改动要你亲口说"
  "Changes need your own words"
  "模型自己想记的只作参考"
  "模型自己想记的，只作为参考留下"
)

required=(
  "海会自己生长"
  "物理抹除只执行你的明确授权或连接器明确传入的删除事件"
)

status=0
for phrase in "${forbidden[@]}"; do
  if rg -F -q -- "$phrase" "${files[@]}"; then
    printf 'forbidden copy still present: %s\n' "$phrase" >&2
    status=1
  fi
done

for phrase in "${required[@]}"; do
  if ! rg -F -q -- "$phrase" "${files[@]}"; then
    printf 'required copy missing: %s\n' "$phrase" >&2
    status=1
  fi
done

exit "$status"
