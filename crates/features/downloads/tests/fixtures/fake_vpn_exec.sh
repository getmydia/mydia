#!/bin/sh
# Stands in for /usr/local/bin/vpn-exec: the first argument names the program
# to run (the real helper allowlists it), the rest are its arguments. `rqbit`
# runs the fake rqbit next to this script. Any other name fails, so a caller
# that forgets the name is caught.
name="$1"
[ -n "$name" ] && shift
case "$name" in
  curl) exec curl "$@" ;;
  rqbit) exec "$(dirname "$0")/fake_rqbit.sh" "$@" ;;
  *) exit 97 ;;
esac
