#!/usr/bin/env bash
# Checks that every `banai` subcommand and --flag in SKILL.md exists in the installed banai CLI.
set -u
cd "$(dirname "$0")"
fail=0
while read -r line; do
  read -ra w <<<"$line"
  path=(banai)
  for word in "${w[@]:1}"; do  # longest prefix of words that is a real subcommand
    [[ $word =~ ^[a-z][a-z-]*$ ]] && banai "${path[@]:1}" "$word" --help >/dev/null 2>&1 || break
    path+=("$word")
  done
  help=$(banai "${path[@]:1}" --help 2>&1)
  for flag in $(grep -oE -- '(^| )--[a-z][a-z0-9-]*' <<<"$line"); do
    grep -qE -- "$flag( |,|$|=)" <<<"$help" || { echo "MISSING: ${path[*]} $flag"; fail=1; }
  done
  echo "ok: ${path[*]}"
done < <(tr '·' '\n' < SKILL.md | grep -oE 'banai( [a-z][a-z-]*)+[^`#]*' | sort -u)
exit $fail
