#!/usr/bin/env bash
# ─── [app] — install `github` from the default branch ────────────────────────
#
# What is built is the remote's default branch as last fetched, which
# `make install` has just done, and never what is checked out: this clone is
# also where github-tui is worked on, and a half-written branch must not become
# the `github` every shell runs.
set -uo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# dotfiles' engine says where its helpers are.
# shellcheck source=/dev/null
source "${DOTFILES_LIB:?run this through make install in dotfiles}/pkg.sh"
ensure_cargo && cargo_can_link || exit 1

# tui-core comes by an https URL that dotfiles' git/gitconfig rewrites to SSH, and
# cargo's own git client can use only a key that ssh-agent holds.
export CARGO_NET_GIT_FETCH_WITH_CLI=true

bin="${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}/bin/github"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
sum(){ sha256sum "$bin" 2>/dev/null; }
# Quiet unless it fails, and then the command's own words: a rerun can lose the cause.
step(){
  local what="$1"; shift
  "$@" >"$tmp/log" 2>&1 && return
  echo "  ❌ github: $what failed:"
  tail -n 20 "$tmp/log" | sed 's/^/       /'
  return 1
}

commit="$(git -C "$here" rev-parse -q --verify 'refs/remotes/origin/HEAD^{commit}')" \
  || { echo "  ❌ github: origin names no default branch: git -C $here remote set-head origin --auto"; exit 1; }

# The dependencies first and apart, because only this can ask for a passphrase or
# a host key, and the drawer `make install` draws has to pause for that.
mkdir "$tmp/src"
step "reading $commit" git -C "$here" archive -o "$tmp/src.tar" "$commit" || exit 1
step "unpacking $commit" tar -xf "$tmp/src.tar" -C "$tmp/src" || exit 1
install_ui_pause
step "cargo fetch" cargo fetch --locked --manifest-path "$tmp/src/Cargo.toml"; fetched=$?
install_ui_resume
((fetched == 0)) || exit 1

# Every time: cargo knows the commit it installed, and does nothing for the same one.
before="$(sum)"
step "cargo install" cargo install --locked --git "file://$here" --rev "$commit" github || exit 1
if [[ "$(sum)" == "$before" ]]; then
  echo "  ✅ github"
else
  echo "  ➡️  github built from ${commit:0:7}"
fi
