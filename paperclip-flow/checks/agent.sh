#!/bin/sh
set -eu
exec "$3" agent "$1" "$2" "${4:-}"
