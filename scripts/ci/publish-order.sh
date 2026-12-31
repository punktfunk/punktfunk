#!/bin/sh
# Print package files in the order to upload them: punktfunk-seats first.
#
#   sh scripts/ci/publish-order.sh dist/*.rpm
#
# The host package needs punktfunk-seats at its own version. A run that stops between two uploads
# must not leave a host package that nobody can install.
printf '%s\n' "$@" | awk '/punktfunk-seats/ { print; next } { rest = rest $0 "\n" } END { printf "%s", rest }'
