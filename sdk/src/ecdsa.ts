// ECDSA P-256 and P-384 signatures, in the two shapes a browser and the host disagree about.
//
// WebCrypto produces and consumes raw `r || s`, 32 bytes each on P-256 and 48 on P-384.
// Everything on the host side — aws-lc-rs, rcgen, X.509 — speaks ASN.1 DER. Neither will take
// the other's, so a device credential converts on the way out. `credential.test.ts` pins the
// round trip and the sign-padding cases; a subtly wrong routine would surface only as a
// signature nobody accepts, with no other symptom.
//
// Platform-neutral: `Uint8Array` in, `Uint8Array` out, nothing named that a browser lacks.

/** Wrap a raw `r || s` signature as `SEQUENCE { INTEGER r, INTEGER s }`: 64 bytes on P-256,
 *  96 on P-384.
 *
 *  DER integers are signed and minimal, so a value with a high top bit gains a leading zero and
 *  leading zeros are dropped. Getting that wrong yields a signature some verifiers take and
 *  others refuse, which is the worst possible failure. */
export const rawToDer = (raw: Uint8Array): Uint8Array => {
	if (raw.length !== 64 && raw.length !== 96) {
		throw new Error("an ECDSA signature is 64 or 96 bytes");
	}
	const half = raw.length / 2;
	const r = derInt(raw.subarray(0, half));
	const s = derInt(raw.subarray(half));
	const out = new Uint8Array(2 + r.length + s.length);
	out[0] = 0x30;
	// A P-384 pair is at most 104 bytes, so never the long form.
	out[1] = r.length + s.length;
	out.set(r, 2);
	out.set(s, 2 + r.length);
	return out;
};

/** One `INTEGER`, minimally encoded and never negative. */
const derInt = (v: Uint8Array): Uint8Array => {
	let i = 0;
	while (i < v.length && v[i] === 0) i++;
	const body = v.subarray(i);
	if (body.length === 0) return new Uint8Array([0x02, 0x01, 0x00]);
	const pad = (body[0] ?? 0) & 0x80 ? 1 : 0;
	const out = new Uint8Array(2 + pad + body.length);
	out[0] = 0x02;
	out[1] = body.length + pad;
	out.set(body, 2 + pad);
	return out;
};

/** Unwrap a DER signature to raw `r || s` of `size`-byte coordinates: 32 on P-256 (the
 *  default), 48 on P-384. Strict: a trailing byte, a long-form length or an integer over `size`
 *  is a refusal, not something to read past — this parses network input. */
export const derToRaw = (der: Uint8Array, size = 32): Uint8Array => {
	let i = 0;
	const bad = () => new Error("bad signature");
	const int = (): Uint8Array => {
		if (der[i++] !== 0x02) throw bad();
		const n = der[i++];
		if (n === undefined || n & 0x80) throw bad();
		let v = der.subarray(i, (i += n));
		while (v.length && v[0] === 0) v = v.subarray(1);
		if (v.length > size) throw bad();
		return v;
	};
	if (der[i++] !== 0x30 || der[i++] !== der.length - 2) throw bad();
	const r = int();
	const s = int();
	if (i !== der.length) throw bad();
	const raw = new Uint8Array(2 * size);
	raw.set(r, size - r.length);
	raw.set(s, 2 * size - s.length);
	return raw;
};

/** What a device signature looks like on the wire. ECDSA's raw `r || s` (64 or 96 bytes)
 *  becomes DER. An ML-DSA signature has one form, and goes as it is. */
export const wireSignature = (raw: Uint8Array): Uint8Array =>
	raw.length === 64 || raw.length === 96 ? rawToDer(raw) : raw;

export const toBase64 = (b: Uint8Array): string => {
	let s = "";
	for (const byte of b) s += String.fromCharCode(byte);
	return btoa(s);
};

export const fromBase64 = (s: string): Uint8Array =>
	Uint8Array.from(atob(s), (c) => c.charCodeAt(0));

export const hexToBytes = (hex: string): Uint8Array =>
	new Uint8Array((hex.match(/../g) ?? []).map((b) => parseInt(b, 16)));
