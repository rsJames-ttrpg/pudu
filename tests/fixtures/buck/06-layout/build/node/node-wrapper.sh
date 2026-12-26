#!/bin/sh
# The custom toolchain's Node: the runner's own, with a marker set.
export PUDU_FIXTURE_NODE=custom
exec node "$@"
