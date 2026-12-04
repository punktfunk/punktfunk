#!/bin/sh
# selftest.sh — check.sh's verdicts on made-up streams: the splash, a frozen window and silence
# fail; a moving picture and a tone pass. Needs ffmpeg with an HEVC encoder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
enc() { ffmpeg -nostdin -loglevel error -f lavfi -i "$1" -t "$2" -c:v libx265 -x265-params log-level=none -f hevc "$t/$3.hevc"; }
# The host's splash: #0d0d0d with a 120x8 bar pulsing at 2.5 fps.
enc "color=c=0x0d0d0d:s=1280x720:r=2.5,drawbox=x=580:y=356:w=120:h=8:c=0x3a3a3a:t=fill:enable='lt(mod(n,8),4)'" 30 splash
enc "color=c=0x808080:s=1280x720:r=60" 10 frozen
enc "testsrc2=s=1280x720:r=60" 10 moving
ffmpeg -nostdin -loglevel error -f lavfi -i "sine=f=440:r=48000" -ac 2 -t 2 -f f32le "$t/tone.f32"
ffmpeg -nostdin -loglevel error -f lavfi -i "anullsrc=r=48000:cl=stereo" -t 2 -f f32le "$t/quiet.f32"

fail=0
expect() { # expect <video> <audio> <picture pass|FAIL> <sound pass|FAIL>
	read -r m n db pic snd <<-EOF
		$(sh "$here/check.sh" --score "$t/$1.hevc" "$t/$2.f32")
	EOF
	if [ "$pic $snd" = "$3 $4" ]; then r=ok; else r=WRONG fail=1; fi
	echo "$r: $1 + $2 -> picture $pic ($m of $n moving), sound $snd ($db dB)"
}
expect splash quiet FAIL FAIL
expect frozen tone FAIL pass
expect moving tone pass pass
exit $fail
