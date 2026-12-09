// GET /_auth/peer — the address and port this request came from, as the socket saw them.
// `ctl console-url` asks it over a connection it opened from a port it bound alone, after checking
// this console's certificate. A relay to the console answers with the relay's own connection, so
// ctl signs no ticket for it.
//
// Public (the `/_auth/` prefix is): a peer learns only its own address. The port comes from the
// header the Bun entry stamps (bun-https.mjs), never from the request; without it the answer is
// `null`, which no probe accepts.
import { defineEventHandler, getRequestHeader } from "h3";
import { peerAddress } from "../../util/auth";

/** Stamped by nitro-entry/bun-https.mjs, which deletes any copy the client sent. */
const PEER_PORT_HEADER = "x-pf-peer-port";

export default defineEventHandler((event) => {
	const stamped = Number(getRequestHeader(event, PEER_PORT_HEADER));
	const port = Number.isInteger(stamped) && stamped > 0 ? stamped : null;
	return { address: peerAddress(event), port };
});
