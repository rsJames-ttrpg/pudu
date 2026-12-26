#!/usr/bin/env bash
# Decides what a run of the release workflow makes, from its triggering event.
#
# Inputs, by environment:
#   EVENT_NAME     push | pull_request
#   REF_TYPE       branch | tag
#   REF_NAME       the branch or tag name
#   SHA            the commit being built
#   CARGO_VERSION  the version in Cargo.toml
#   ON_MAIN        true | false: whether SHA is an ancestor of origin/main
#
# Prints key=value lines for $GITHUB_OUTPUT:
#   kind              tag | main | pr
#   expected_version  what `pudu --version` must print after "pudu "
#   build_version     the value for PUDU_BUILD_VERSION (empty for a tag)
#   release_tag       vX.Y.Z, main-latest, or empty
#
# A version tag must be exactly v$CARGO_VERSION and on main; otherwise this
# prints nothing on stdout, gives a one-line reason on stderr and exits 1.
set -euo pipefail

refuse() {
  echo "release-plan: $*" >&2
  exit 1
}

short_sha=${SHA:0:7}

case "$EVENT_NAME/$REF_TYPE" in
  push/tag)
    if [[ "$REF_NAME" != "v$CARGO_VERSION" ]]; then
      refuse "tag $REF_NAME does not match Cargo.toml's version (expected v$CARGO_VERSION)"
    fi
    if [[ "$ON_MAIN" != "true" ]]; then
      refuse "tag $REF_NAME is not on main"
    fi
    kind="tag"
    build_version=
    expected_version=$CARGO_VERSION
    release_tag=$REF_NAME
    ;;
  push/branch)
    if [[ "$REF_NAME" != "main" ]]; then
      refuse "a push to branch $REF_NAME makes no release (only main does)"
    fi
    kind="main"
    build_version="$CARGO_VERSION+main.$short_sha"
    expected_version=$build_version
    release_tag=main-latest
    ;;
  pull_request/*)
    kind="pr"
    build_version="$CARGO_VERSION+pr.$short_sha"
    expected_version=$build_version
    release_tag=
    ;;
  *)
    refuse "unexpected event $EVENT_NAME for a $REF_TYPE"
    ;;
esac

echo "kind=$kind"
echo "expected_version=$expected_version"
echo "build_version=$build_version"
echo "release_tag=$release_tag"
