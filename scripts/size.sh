#!/bin/sh
# Print the lines and branch points of each area, so a change can show what it cut.
# Usage: scripts/size.sh
# A branch point is one `if`, match arm (`=>`), `&&`, `||`, `?` exit or `return` in Rust, and one
# `if`, `case`, `?:`, `&&`, `||` or `??` in TypeScript. Test code is counted on its own: Rust files
# named *test*.rs or under a tests/ folder, and TypeScript *.test.ts files and web/e2e.
# Inline #[cfg(test)] modules count as code.
set -eu
root=$(git -C "$(dirname "$0")/.." rev-parse --show-toplevel)

rust_branch='\bif\b|=>|&&|\|\||\?[;).,]|\breturn\b'
ts_branch='\bif\b|\bcase\b|\s\?\s|&&|\|\||\?\?'

# Sum the lines and branch points of the files named on stdin.
measure() {
    pattern=$1
    files=$(cat)
    if [ -z "$files" ]; then
        echo "0 0"
        return
    fi
    lines=$(printf '%s\n' "$files" | xargs cat | wc -l | tr -d ' ')
    branches=$(printf '%s\n' "$files" | xargs rg -o -c --no-filename -e "$pattern" |
        awk '{ n += $1 } END { print n + 0 }')
    echo "$lines $branches"
}

row() {
    printf '%-16s %8s %9s\n' "$1" "$2" "$3"
}

rust_code() { fd -e rs . "$@" -E '*test*' -E 'tests'; }
rust_test() { fd -e rs . "$@" | rg '(test[^/]*\.rs$|/tests/)'; }

row area lines branches
for area in view serve cli; do
    set -- $(rust_code "$root/src/$area" | { cat; [ -f "$root/src/$area.rs" ] && echo "$root/src/$area.rs"; true; } | measure "$rust_branch")
    row "src/$area" "$1" "$2"
done
set -- $( (fd -e rs . "$root/src" -E 'view' -E 'serve' -E 'cli' -E 'view.rs' -E 'serve.rs' -E 'cli.rs' -E '*test*' -E 'tests') | measure "$rust_branch")
row "src/core" "$1" "$2"
set -- $(fd -e ts -e tsx . "$root/web/src" -E vendor -E '*.test.ts' -E '*.test.tsx' | measure "$ts_branch")
row "web/src" "$1" "$2"
set -- $( (rust_test "$root/src"; fd -e rs . "$root/tests") | measure "$rust_branch")
row "rust tests" "$1" "$2"
set -- $( (fd -e ts -e tsx '\.test\.tsx?$' "$root/web/src"; fd -e ts . "$root/web/e2e") | measure "$ts_branch")
row "web tests" "$1" "$2"
if [ -d "$root/paperclip-flow" ]; then
    set -- $(fd -e rs . "$root/paperclip-flow" | measure "$rust_branch")
    row "paperclip-flow" "$1" "$2"
fi
