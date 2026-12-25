#!/usr/bin/env bash
H=$HOME/.cache/10wh-sextant; O=$H/out/engine-platform.json
$H/heavy.sh 222 cargo test -p sextant-platform --locked --no-run --message-format=json >$O 2>$O.err || { jq -r 'select(.reason=="compiler-message" and .message.level=="error")|.message.rendered' $O | head -60; exit 1; }
cp "$(jq -r 'select(.executable!=null and .target.name=="labwc")|.executable' $O | tail -1)" $H/bin/engine-labwc
( cd crates/sextant-platform; $H/heavy.sh 222 "$(jq -r 'select(.executable!=null and .target.kind[0]=="lib")|.executable' $O | tail -1)" clipboard 2>&1 | tail -4 )
$H/bench/engine/run.sh engine-labwc engine-labwc platform.py 2>&1 | tail -40
