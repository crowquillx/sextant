#!/usr/bin/env bash
# run.sh BIN OUT DRIVER [VAR=value...]: sandbox.sh from an empty environment, so nothing of the live session reaches even bwrap itself.
H=$HOME/.cache/10wh-sextant; b=$1 o=$2 d=$3; shift 3
exec env -i HOME="$HOME" PATH=/usr/bin:/bin LANG=C.UTF-8 ROOT="$PWD" "$@" $H/bench/sandbox.sh $H/bin/$b $H/out/$o engine/$d
