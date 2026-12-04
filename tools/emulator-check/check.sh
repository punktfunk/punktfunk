#!/bin/sh
# check.sh <list> [out-dir] — launch each listed title through a real host and score picture and sound.
# A row of <list>: <label> <library-id> [seconds]. Env: PF_PROBE, PF_HOST (host:port), PF_PIN,
# PUNKTFUNK_CONFIG_DIR (the paired probe identity); optional PF_AS (profile), PF_MODE, PF_MOVING.
set -u

mode=${PF_MODE:-1280x720x60}
# Frames with contrast that differ from the one before. The splash's 120x8 bar moves no
# percentile, and a frozen or empty window changes no frame.
need=${PF_MOVING:-120}

# moving <file>: "<moving> <frames>" for an Annex-B HEVC stream.
moving() {
	ffmpeg -nostdin -nostats -hide_banner -i "$1" -an \
		-vf 'signalstats,metadata=print:file=-' -f null - 2>/dev/null |
		awk -F= '
			/^frame:/ { if (n++ && hi - lo > 16 && dif > 0) m++ }
			/YLOW=/ { lo = $2 } /YHIGH=/ { hi = $2 } /YDIF=/ { dif = $2 }
			END { if (n && hi - lo > 16 && dif > 0) m++; printf "%d %d\n", m, n }'
}

# peak <file>: the loudest sample in dB of decoded 48 kHz stereo f32, or "none".
peak() {
	[ -s "$1" ] || { echo none; return; }
	ffmpeg -nostdin -nostats -hide_banner -f f32le -ar 48000 -ac 2 -i "$1" \
		-af volumedetect -f null - 2>&1 | sed -n 's/.*max_volume: \(.*\) dB.*/\1/p'
}

# verdict <moving> <peak>: "<picture> <sound>", each pass or FAIL.
verdict() {
	pic=FAIL snd=FAIL
	[ "$1" -ge "$need" ] && pic=pass
	case $2 in none | '' | -inf) ;; *) awk "BEGIN { exit !($2 > -50) }" && snd=pass ;; esac
	echo "$pic $snd"
}

# --score <video> <audio>: "<moving> <frames> <peak> <picture> <sound>" for files a run left.
if [ "${1:-}" = --score ]; then
	read -r m n <<-EOF
		$(moving "$2")
	EOF
	db=$(peak "$3")
	echo "$m $n $db $(verdict "$m" "$db")"
	exit
fi
list=${1:?usage: check.sh <list> [out-dir]}
out=${2:-emulator-check-$(date +%Y%m%d-%H%M%S)}
: "${PF_PROBE:?set PF_PROBE to a punktfunk-probe binary}"
: "${PF_HOST:?set PF_HOST to the host as host:port}"
: "${PF_PIN:?set PF_PIN to the fingerprint the pairing printed}"
mkdir -p "$out"
printf 'label\tmoving\tframes\tpeak_db\tpicture\tsound\n' >"$out/results.tsv"

while read -r label id secs _; do
	case $label in '' | '#'*) continue ;; esac
	v="$out/$label.hevc" a="$out/$label.f32"
	echo "== $label ($id)"
	"$PF_PROBE" --connect "$PF_HOST" --pin "$PF_PIN" ${PF_AS:+--as "$PF_AS"} --mode "$mode" \
		--codec hevc --launch "$id" --seconds "${secs:-120}" --out "$v" --audio-out "$a" --quit \
		</dev/null >"$out/$label.log" 2>&1
	read -r m n <<-EOF
		$(moving "$v")
	EOF
	db=$(peak "$a")
	read -r pic snd <<-EOF
		$(verdict "$m" "${db:-none}")
	EOF
	printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$label" "$m" "$n" "${db:-none}" "$pic" "$snd" >>"$out/results.tsv"
	echo "   picture $pic ($m of $n frames moving), sound $snd (peak ${db:-none} dB)"
done <"$list"
column -t "$out/results.tsv"
