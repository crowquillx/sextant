#!/usr/bin/env bash
# benches.sh TEST...: builds this worktree's tests, then runs the named benchmarks one by one
H=$HOME/.cache/10wh-sextant; O=$H/out/engine-tests.json
$H/heavy.sh 222 cargo test -p sextant --locked --no-run --message-format=json >$O 2>$O.err || { jq -r 'select(.reason=="compiler-message" and .message.level=="error")|.message.rendered' $O | head -60; exit 1; }
T=$(jq -r 'select(.executable!=null and .profile.test==true)|.executable' $O | tail -1); echo "bin $T"; cd crates/sextant
for t in "$@"; do echo "== $t load $(cut -d' ' -f1 /proc/loadavg)"; SEXTANT_BENCH_DIR=$H/tmp $H/heavy.sh 222 timeout 150 $T scaling_bench::$t --ignored --nocapture --test-threads 1 2>&1 | grep -v '^$\|^running\|^test result' | cut -c1-460; done
