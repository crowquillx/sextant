#!/usr/bin/env bash
# buildapp.sh NAME: the app of this worktree, kept as bin/NAME
H=$HOME/.cache/10wh-sextant; $H/heavy.sh 222 cargo build -p sextant --locked >$H/out/bin-$1.txt 2>&1 || { grep -A9 '^error' $H/out/bin-$1.txt | head -60; exit 1; }
cp $HOME/REPOS/sextant/target/debug/sextant $H/bin/$1; echo built $1
