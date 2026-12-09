#!/bin/sh
# Stands in for ssh in tests: drops the host argument and runs the command locally.
shift
exec "$@"
