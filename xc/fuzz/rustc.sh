#!/bin/sh
# Cargo's RUSTC_WRAPPER for fuzz.sh: coverage for xc's engine only. libFuzzer reads every
# counter after each input, and those of the linked libraries made it many times slower.
# The codec target gets it too: the engine's generic readers, such as lz4's, are compiled there.
rustc=$1
shift
crate=
previous=
for argument; do
  [ "$previous" = --crate-name ] && crate=$argument
  previous=$argument
done
case "$crate" in
  xc_core | xc_cli | tar | codec)
    exec "$rustc" "$@" -Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4 \
      -Cllvm-args=-sanitizer-coverage-inline-8bit-counters -Cllvm-args=-sanitizer-coverage-pc-table \
      -Cllvm-args=-sanitizer-coverage-trace-compares
    ;;
esac
exec "$rustc" "$@"
