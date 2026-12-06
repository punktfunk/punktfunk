#!/bin/sh
# selftest.sh — check.sh's verdicts on made-up streams: the splash, a frozen window, silence and
# one chime fail; a moving picture and a tone pass. Needs ffmpeg with an HEVC encoder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
enc() { ffmpeg -nostdin -loglevel error -f lavfi -i "$1" -t "$2" -c:v libx265 -x265-params log-level=none -f hevc "$t/$3.hevc"; }
# The host's splash: #0d0d0d with a 120x8 bar pulsing at 2.5 fps.
enc "color=c=0x0d0d0d:s=1280x720:r=2.5,drawbox=x=580:y=356:w=120:h=8:c=0x3a3a3a:t=fill:enable='lt(mod(n,8),4)'" 30 splash
enc "color=c=0x808080:s=1280x720:r=60" 10 frozen
enc "testsrc2=s=1280x720:r=60" 10 moving
aud() { ffmpeg -nostdin -loglevel error -f lavfi -i "$1" -ac 2 -t 30 -f f32le "$t/$2.f32"; }
aud "sine=f=440:r=48000" tone
aud "anullsrc=r=48000:cl=stereo" quiet
# One second of tone in thirty: the OS's sound for a new device, not a game.
aud "sine=f=880:r=48000,volume='if(lt(t,1),1,0)':eval=frame" chime

fail=0
expect() { # expect <video> <audio> <picture pass|FAIL> <sound pass|FAIL>
	read -r m n s pic snd <<-EOF
		$(sh "$here/check.sh" --score "$t/$1.hevc" "$t/$2.f32")
	EOF
	if [ "$pic $snd" = "$3 $4" ]; then r=ok; else r=WRONG fail=1; fi
	echo "$r: $1 + $2 -> picture $pic ($m of $n moving), sound $snd ($s s loud)"
}
expect splash quiet FAIL FAIL
expect frozen chime FAIL FAIL
expect frozen tone FAIL pass
expect moving tone pass pass
exit $fail
