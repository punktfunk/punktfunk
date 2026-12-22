#!/bin/sh
# Every config-dir path the plugin runner reads must be bound into its unit's empty home, and
# allowed by the AppArmor profile that replaces those binds where namespaces are restricted. The
# same holds for the runner of a seat on a person's own account, over the seat's config dir.
#
# `ProtectHome=tmpfs` means an unnamed path does not exist for the runner; the profile denies the
# whole config dir below its allow-list. Names come from the SDK; for a nested file the first
# component names the directory bind that keeps renames visible.
set -eu
cd "$(dirname "$0")/../.."

UNIT=scripts/punktfunk-scripting.service
SEAT=scripts/punktfunk-scripting-seat@.service
AA=packaging/linux/apparmor/punktfunk-scripting

names=$(grep -rhoE 'path\.join\((configDir\(\)|configDir|config), "[^"]+"' sdk/src |
	sed -E 's/.*"([^"]+)"/\1/' | sort -u)

# Names only the Windows runner uses: no Linux unit binds them.
WINDOWS_ONLY="plugin-compiled"

rc=0
for n in $names; do
	case " $WINDOWS_ONLY " in *" $n "*) continue ;; esac
	grep -q "punktfunk/$n" "$UNIT" || {
		echo "$UNIT: the runner reads \$config/$n and this unit never binds it"
		rc=1
	}
	# A person's own account runs no loose script.
	[ "$n" = scripts ] || grep -q "seats/%i/config/$n" "$SEAT" || {
		echo "$SEAT: the runner reads \$config/$n and this unit never binds it"
		rc=1
	}
	grep -E '^ *priority=1 .*@\{(HOME|PF_HOMES)\}' "$AA" | grep -qE "[/{,]${n}[,}/ ]" || {
		echo "$AA: the runner reads \$config/$n and its profile never allows it"
		rc=1
	}
	[ "$n" = scripts ] || grep '^ *priority=1 .*punktfunk-seats' "$AA" | grep -qE "[/{,]${n}[,}/ ]" || {
		echo "$AA: the seat's runner reads \$config/$n and its profile never allows it"
		rc=1
	}
done

# Root's manager applies the binds to ExecStartPre too, before its mkdir has made the directories.
if grep -nE '^Bind(ReadOnly)?Paths=(.* )?%h/' "$UNIT"; then
	echo "$UNIT: a bind in the home needs a '-' prefix, or root's runner fails at NAMESPACE"
	exit 1
fi

if [ "$rc" != 0 ]; then
	echo "add a Bind*Paths line — under the tmpfs home an unbound path is ENOENT, not a permission error"
fi
exit "$rc"
