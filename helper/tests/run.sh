#!/bin/sh
# Run every helper test as an ordinary user (fakes for mount and friends; nothing is mounted).
cd "$(dirname "$0")/.." && exec python3 -I -W ignore::ResourceWarning -m unittest discover -s tests "$@"
