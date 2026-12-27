#!/bin/sh
# Cargo's RUSTC_WRAPPER for fuzz.sh: coverage for xxbackup's engine only. libFuzzer reads every
# counter after each input, and those of the linked libraries made it many times slower.
rustc=$1
shift
crate=
previous=
for argument; do
  [ "$previous" = --crate-name ] && crate=$argument
  previous=$argument
done
case "$crate" in
  # The targets too: generic code of the engine is compiled there. `tar` is also a library, a small one.
  checkpoint | client | index | ipc | manifest | part | records | restore | server | tar | text | xb_core | xb_format | xb_proto | xb_store | xs_wire)
    exec "$rustc" "$@" -Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4 \
      -Cllvm-args=-sanitizer-coverage-inline-8bit-counters -Cllvm-args=-sanitizer-coverage-pc-table \
      -Cllvm-args=-sanitizer-coverage-trace-compares
    ;;
esac
exec "$rustc" "$@"
