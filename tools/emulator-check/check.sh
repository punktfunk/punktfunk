#!/bin/sh
# check.sh <list> [out-dir] — launch each listed title through a real host and score picture and sound.
# A row of <list>: <label> <library-id> [seconds]. Env: PF_PROBE, PF_HOST (host:port), PF_PIN,
# PUNKTFUNK_CONFIG_DIR (the paired probe identity); optional PF_AS (profile), PF_MODE, PF_MOVING,
# PF_LOUD, PF_MGMT (the management API as host:port, default port 47990).
set -u

mode=${PF_MODE:-1280x720x60}
# Frames with contrast that differ from the one before. The splash's 120x8 bar moves no
# percentile, and a frozen or empty window changes no frame.
need=${PF_MOVING:-120}
# Seconds of sound above -50 dB RMS. One chime of the OS is not a game playing.
loud_need=${PF_LOUD:-10}

# moving <file>: "<moving> <frames>" for an Annex-B HEVC stream.
moving() {
	ffmpeg -nostdin -nostats -hide_banner -i "$1" -an \
		-vf 'signalstats,metadata=print:file=-' -f null - 2>/dev/null |
		awk -F= '
			/^frame:/ { if (n++ && hi - lo > 16 && dif + 0 > 0) m++ }
			/YLOW=/ { lo = $2 } /YHIGH=/ { hi = $2 } /YDIF=/ { dif = $2 }
			END { if (n && hi - lo > 16 && dif + 0 > 0) m++; printf "%d %d\n", m, n }'
}

# loud <file>: the seconds of decoded 48 kHz stereo f32 whose RMS is above -50 dB.
loud() {
	[ -s "$1" ] || { echo 0; return; }
	ffmpeg -nostdin -nostats -hide_banner -f f32le -ar 48000 -ac 2 -i "$1" \
		-af 'asetnsamples=48000,astats=metadata=1:reset=1,ametadata=print:key=lavfi.astats.Overall.RMS_level:file=/dev/stdout' \
		-f null - 2>/dev/null | awk -F= '/RMS_level=/ && $2 != "-inf" && $2 + 0 > -50 { n++ } END { print n + 0 }'
}

# verdict <moving> <loud>: "<picture> <sound>", each pass or FAIL.
verdict() {
	pic=FAIL snd=FAIL
	[ "$1" -ge "$need" ] && pic=pass
	[ "$2" -ge "$loud_need" ] && snd=pass
	echo "$pic $snd"
}

# --score <video> <audio>: "<moving> <frames> <loud> <picture> <sound>" for files a run left.
if [ "${1:-}" = --score ]; then
	read -r m n <<-EOF
		$(moving "$2")
	EOF
	s=$(loud "$3")
	echo "$m $n $s $(verdict "$m" "$s")"
	exit
fi
list=${1:?usage: check.sh <list> [out-dir]}
out=${2:-emulator-check-$(date +%Y%m%d-%H%M%S)}
: "${PF_PROBE:?set PF_PROBE to a punktfunk-probe binary}"
: "${PF_HOST:?set PF_HOST to the host as host:port}"
: "${PF_PIN:?set PF_PIN to the fingerprint the pairing printed}"
mgmt=${PF_MGMT:-${PF_HOST%:*}:47990}
mkdir -p "$out"
printf 'label\tmoving\tframes\tloud_s\tpicture\tsound\n' >"$out/results.tsv"

# end <library id>: end the title if this identity left it running. The host adopts a running
# copy at the next launch, so a title not ended first would be scored on its old settings.
end() {
	curl -sk -o /dev/null --max-time 20 -X POST -H 'Content-Type: application/json' \
		--cert "$PUNKTFUNK_CONFIG_DIR/client-cert.pem" --key "$PUNKTFUNK_CONFIG_DIR/client-key.pem" \
		--data "{\"app_id\":\"$1\",\"streaming\":true}" "https://$mgmt/api/v1/game/end"
}

while read -r label id secs _; do
	case $label in '' | '#'*) continue ;; esac
	v="$out/$label.hevc" a="$out/$label.f32"
	echo "== $label ($id)"
	end "$id"
	# The pad presses A and B in turn and sweeps its sticks, so a title gets past a screen
	# that waits for a button, under a binding by name or by position.
	"$PF_PROBE" --connect "$PF_HOST" --pin "$PF_PIN" ${PF_AS:+--as "$PF_AS"} --mode "$mode" \
		--codec hevc --launch "$id" --seconds "${secs:-120}" --out "$v" --audio-out "$a" --quit \
		--gamepad xbox360 --pad-kind xbox360 --pad-soak "${secs:-120}" \
		</dev/null >"$out/$label.log" 2>&1
	end "$id"
	read -r m n <<-EOF
		$(moving "$v")
	EOF
	s=$(loud "$a")
	read -r pic snd <<-EOF
		$(verdict "$m" "$s")
	EOF
	printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$label" "$m" "$n" "$s" "$pic" "$snd" >>"$out/results.tsv"
	echo "   picture $pic ($m of $n frames moving), sound $snd ($s s above -50 dB)"
done <"$list"
column -t "$out/results.tsv"
