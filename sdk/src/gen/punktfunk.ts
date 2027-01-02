import * as Data from "effect/Data"
import * as Effect from "effect/Effect"
import type { SchemaError } from "effect/Schema"
import * as Schema from "effect/Schema"
import * as Stream from "effect/Stream"
import * as Sse from "effect/encoding/Sse"
import * as HttpClient from "effect/http/HttpClient"
import * as HttpClientError from "effect/http/HttpClientError"
import * as HttpClientRequest from "effect/http/HttpClientRequest"
import * as HttpClientResponse from "effect/http/HttpClientResponse"
// non-recursive definitions
export type ActionInfo = { readonly "available": boolean, readonly "danger": boolean, readonly "group": string, readonly "id": string, readonly "permitted": boolean, readonly "title": string, readonly "unavailable_code"?: string | null, readonly "unavailable_reason"?: string | null } & { readonly [x: string]: Schema.Json }
export const ActionInfo = Schema.StructWithRest(Schema.Struct({ "available": Schema.Boolean.annotate({ "description": "Platform probe. A VM that cannot S3 lists sleep as unavailable rather than a dead switch." }), "danger": Schema.Boolean.annotate({ "description": "Double-confirm hint: reboot/shutdown lose state, and so does `display.release` while a\nkept screen is a gamescope, whose programs close with it." }), "group": Schema.String, "id": Schema.String.annotate({ "description": "Invoke path parameter (`power.sleep`, …).", "examples": ["power.sleep"] }), "permitted": Schema.Boolean.annotate({ "description": "Whether THIS caller may invoke it. Admin: always. Cert: the live `GRANT_POWER` bit for\npower, the manage grant for `host.update` and `display.release`, its own live session for\n`display.next`." }), "title": Schema.String.annotate({ "description": "Clients localize known ids and fall back to this for unknown ones." }), "unavailable_code": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The id of `unavailable_reason`: the host message `apierr_<code>`. Absent when the reason\nis the system's own words." })), "unavailable_reason": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One action as the caller sees it (`GET /actions`).", "identifier": "ActionInfo" })
export type ApiError = { readonly "code"?: string | null, readonly "error": string, readonly "params"?: { readonly [x: string]: string } | null } & { readonly [x: string]: Schema.Json }
export const ApiError = Schema.StructWithRest(Schema.Struct({ "code": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The sentence's id: the message `apierr_<code>` in the host's messages." })), "error": Schema.String.annotate({ "description": "The sentence in English, or developer text when `code` is absent." }), "params": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, Schema.String).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), Schema.Null]).annotate({ "description": "The values of that message's placeholders, by name." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Envelope for every non-2xx body.\n\nA sentence written for a person carries `code`: an app words it as the host message\n`apierr_<code>` with `params`, and shows `error` for a code it does not know. Without\n`code`, `error` is developer text and an app words the failure itself.", "identifier": "ApiError" })
export type ActionOutcome = { readonly "monitor"?: string | null } & { readonly [x: string]: Schema.Json }
export const ActionOutcome = Schema.StructWithRest(Schema.Struct({ "monitor": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`display.next`: the connector streamed from now on.", "examples": ["HDMI-A-1"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What `display.next` or `display.release` did (`200`). Power actions answer `202` with no body.", "identifier": "ActionOutcome" })
export type Challenge = { readonly "expires_in": number, readonly "nonce": string } & { readonly [x: string]: Schema.Json }
export const Challenge = Schema.StructWithRest(Schema.Struct({ "expires_in": Schema.Number.annotate({ "description": "Seconds this nonce remains signable.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "nonce": Schema.String.annotate({ "description": "32 random bytes, lowercase hex. Single-use, and short-lived." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`POST /auth/device/challenge` → the nonce to sign.", "identifier": "Challenge" })
export type NextKey = { readonly "device_key": string, readonly "signature": string } & { readonly [x: string]: Schema.Json }
export const NextKey = Schema.StructWithRest(Schema.Struct({ "device_key": Schema.String.annotate({ "description": "Base64 SPKI of a P-384 or ML-DSA-87 public key." }), "signature": Schema.String.annotate({ "description": "Base64 signature by that key over the same message as the request's `signature`." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A device's next key, proven by its own signature over the exchange's message.", "identifier": "NextKey" })
export type TokenGrant = { readonly "expires_at": number, readonly "fingerprint": string, readonly "next_key"?: boolean, readonly "token": string } & { readonly [x: string]: Schema.Json }
export const TokenGrant = Schema.StructWithRest(Schema.Struct({ "expires_at": Schema.Number.annotate({ "description": "Unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "fingerprint": Schema.String.annotate({ "description": "The device's own fingerprint, so a client can show which identity it is using. It stays\nthe fingerprint of the key the device paired with after the device moves to a next key." }), "next_key": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The host took the request's `next_key`: the device signs with that key from now on.\nAlways sent; a host before 0.49 sends none." })), "token": Schema.String.annotate({ "description": "Present as `Authorization: Bearer <token>`." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "TokenGrant" })
export type PersonProfile = { readonly "accent"?: string | null, readonly "display_name": string, readonly "has_avatar": boolean, readonly "id": string } & { readonly [x: string]: Schema.Json }
export const PersonProfile = Schema.StructWithRest(Schema.Struct({ "accent": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`#RRGGBB`." })), "display_name": Schema.String, "has_avatar": Schema.Boolean.annotate({ "description": "It has a picture, at `GET /auth/person/profile/avatar`." }), "id": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A person's own profile, as their pages show it.", "identifier": "PersonProfile" })
export type PersonTicket = { readonly "ticket": string } & { readonly [x: string]: Schema.Json }
export const PersonTicket = Schema.StructWithRest(Schema.Struct({ "ticket": Schema.String.annotate({ "description": "`<unix seconds>.<nonce>.<profile id>.<HMAC-SHA256>`, as the page's `ticket` carries it." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The ticket `ctl console-url` wrote into the page it opened.", "identifier": "PersonTicket" })
export type PersonGrant = { readonly "expires_at": number, readonly "profile": string, readonly "token": string } & { readonly [x: string]: Schema.Json }
export const PersonGrant = Schema.StructWithRest(Schema.Struct({ "expires_at": Schema.Number.annotate({ "description": "Unix seconds; it ends sooner when this host stops or the session is closed.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "profile": Schema.String.annotate({ "description": "The profile it is for: this seat host's own." }), "token": Schema.String.annotate({ "description": "Present as `Authorization: Bearer <token>` to this seat host, or as\n`X-Punktfunk-Person-Session` to the box. 64 lowercase hex." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A session a ticket opened.", "identifier": "PersonGrant" })
export type PersonSessionToken = { readonly "token": string } & { readonly [x: string]: Schema.Json }
export const PersonSessionToken = Schema.StructWithRest(Schema.Struct({ "token": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A session token the box asks about.", "identifier": "PersonSessionToken" })
export type PersonOf = { readonly "profile": string } & { readonly [x: string]: Schema.Json }
export const PersonOf = Schema.StructWithRest(Schema.Struct({ "profile": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Whose a live session is. The person lane stamps it on each of its calls.", "identifier": "PersonOf" })
export type ClientLogMeta = { readonly "device_name": string, readonly "fingerprint_prefix": string, readonly "id": string, readonly "received_ms": number, readonly "size_bytes": number } & { readonly [x: string]: Schema.Json }
export const ClientLogMeta = Schema.StructWithRest(Schema.Struct({ "device_name": Schema.String.annotate({ "description": "Paired device name at upload, filesystem-sanitized." }), "fingerprint_prefix": Schema.String.annotate({ "description": "First 16 hex chars of the pairing fingerprint — enough to match the roster\nwithout repeating the full identity in every filename." }), "id": Schema.String.annotate({ "description": "Filename stem; pass to fetch/delete." }), "received_ms": Schema.Number.annotate({ "description": "Upload time (unix ms from the file mtime, not the stem timestamp).", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "size_bytes": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ClientLogMeta" })
export type ClientLogUploaded = { readonly "id": string } & { readonly [x: string]: Schema.Json }
export const ClientLogUploaded = Schema.StructWithRest(Schema.Struct({ "id": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ClientLogUploaded" })
export type PairedClient = { readonly "fingerprint": string, readonly "label"?: string | null, readonly "not_after_unix"?: number | null, readonly "not_before_unix"?: number | null, readonly "subject"?: string | null } & { readonly [x: string]: Schema.Json }
export const PairedClient = Schema.StructWithRest(Schema.Struct({ "fingerprint": Schema.String.annotate({ "description": "Lowercase hex SHA-256 of the client certificate DER — the client's stable id here.", "examples": ["9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"] }), "label": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Operator-assigned display name (`PATCH /clients/{fp}`). The only way to tell two\npaired Moonlight devices apart; absent until somebody names the device.", "examples": ["Living Room TV"] })), "not_after_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "Certificate validity end (unix seconds)." })), "not_before_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "Certificate validity start (unix seconds)." })), "subject": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Certificate subject if the DER parses. Do not display as a device name: every\nmoonlight-common-c client self-signs `CN=NVIDIA GameStream Client`, so this names\nthe protocol. [`Self::label`] is the field to show." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A paired (certificate-pinned) Moonlight client.", "identifier": "PairedClient" })
export type UnpairAllResult = { readonly "unpaired": number } & { readonly [x: string]: Schema.Json }
export const UnpairAllResult = Schema.StructWithRest(Schema.Struct({ "unpaired": Schema.Number.annotate({ "examples": [3], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Bulk-unpair result, shared by `/clients` and `/native/clients`.\n\nA count, not 204: unpair-everything is idempotent, and the operator still\nneeds to know whether that was three devices or none.", "identifier": "UnpairAllResult" })
export type RenameClient = { readonly "label"?: string | null } & { readonly [x: string]: Schema.Json }
export const RenameClient = Schema.StructWithRest(Schema.Struct({ "label": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Display name. `null` or empty/whitespace clears it (listed by fingerprint alone).\n\nScrubbed with the native-plane sanitizer: control characters and Unicode bidi\noverrides stripped (one device could impersonate another in this list), whitespace\ncollapsed, capped at 64 bytes of UTF-8.", "examples": ["Living Room TV"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Body of `PATCH /clients/{fingerprint}` — the device's display name.", "identifier": "RenameClient" })
export type AvailableCompositor = { readonly "available": boolean, readonly "default": boolean, readonly "id": string, readonly "label": string } & { readonly [x: string]: Schema.Json }
export const AvailableCompositor = Schema.StructWithRest(Schema.Struct({ "available": Schema.Boolean.annotate({ "description": "Usable now: the live session's compositor, the `PUNKTFUNK_COMPOSITOR` pin, or a backend\nwhose own probe passes." }), "default": Schema.Boolean.annotate({ "description": "True for the backend an `Auto` (unspecified) request resolves to right now." }), "id": Schema.String.annotate({ "description": "Stable id (`kwin` | `gamescope` | `mutter` | `wlroots` | `hyprland` | `niri` | `umbriel` | `mango` |\n`aqueous`); pass to `--compositor`." }), "label": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A compositor backend and whether it is usable now.", "identifier": "AvailableCompositor" })
export type Remedy = { readonly "command"?: string | null, readonly "relogin_required": boolean, readonly "text": string } & { readonly [x: string]: Schema.Json }
export const Remedy = Schema.StructWithRest(Schema.Struct({ "command": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "relogin_required": Schema.Boolean.annotate({ "description": "Fix takes effect only after logout. `systemd --user` keeps the group set it started with." }), "text": Schema.String.annotate({ "description": "English fallback. The console overrides it by check id." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Operator action. Copy-paste only: the host is unprivileged and does not run the command.\nJoining `punktfunk` is opt-in — write on the vhci `attach` node materialises arbitrary USB.", "identifier": "Remedy" })
export type Severity = "info" | "warning" | "critical"
export const Severity = Schema.Literals(["info", "warning", "critical"]).annotate({ "description": "Weight of a non-ok status. Orthogonal to [`CheckStatus`]: a check can `warn` about something\n`critical` (degraded, not dead). The console sorts by both.", "identifier": "Severity" })
export type CheckSource = "startup" | "event" | "refresh"
export const CheckSource = Schema.Literals(["startup", "event", "refresh"]).annotate({ "description": "Origin of a verdict. `Event` is one an event source pushes ([`Diagnostics::set`]).", "identifier": "CheckSource" })
export type CheckStatus = "ok" | "warn" | "fail" | "inapplicable"
export const CheckStatus = Schema.Literals(["ok", "warn", "fail", "inapplicable"]).annotate({ "description": "Probe result. `Inapplicable` is not `Ok`: \"never on this box\" and \"works here\" are different\nanswers on the troubleshooting page.", "identifier": "CheckStatus" })
export type GameSession = "auto" | "dedicated"
export const GameSession = Schema.Literals(["auto", "dedicated"]).annotate({ "description": "How a session that launches a game is served\n(`design/gamemode-and-dedicated-sessions.md`). Top-level\n[`DisplayPolicy`] field, not part of [`EffectivePolicy`], so a preset\nnever clobbers it. Linux-only in effect.", "identifier": "GameSession" })
export type Identity = "shared" | "per-client" | "per-client-mode"
export const Identity = Schema.Literals(["shared", "per-client", "per-client-mode"]).annotate({ "description": "Stable identity so DEs persist per-display config (KDE scaling). Carried\nas Windows EDID serial + IddCx connector index, KWin per-slot output\nname, and the host-persisted Mutter scale map.", "identifier": "Identity" })
export type KeepAlive = { readonly "mode": "off" } & { readonly [x: string]: Schema.Json } | { readonly "mode": "duration", readonly "seconds": number } & { readonly [x: string]: Schema.Json } | { readonly "mode": "forever" } & { readonly [x: string]: Schema.Json }
export const KeepAlive = Schema.Union([Schema.StructWithRest(Schema.Struct({ "mode": Schema.Literal("off") }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "mode": Schema.Literal("duration"), "seconds": Schema.Number.annotate({ "description": "Linger seconds, clamped to `0..=86400` on write. Longer is\n`forever` in practice; unclamped `u32` is ~136 years and a\nnonsense `expires_in_ms`.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Linger `seconds` after the last session leaves; a reconnect inside\nthe window reuses the display." }), Schema.StructWithRest(Schema.Struct({ "mode": Schema.Literal("forever") }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Until host shutdown or `POST /display/release` (force-releases\n`Pinned` like `Lingering`). The `gaming-rig` preset selects this." })], { mode: "oneOf" }).annotate({ "description": "Linger after the last client detaches. Tagged on `mode` so the web form\nand OpenAPI stay `{\"mode\":\"off\"}` / `{\"mode\":\"duration\",\"seconds\":N}` /\n`{\"mode\":\"forever\"}`. On gamescope's bare spawn this also keeps the\nnested session and its game.", "identifier": "KeepAlive" })
export type ModeConflict = "separate" | "steal" | "join" | "reject"
export const ModeConflict = Schema.Literals(["separate", "steal", "join", "reject"]).annotate({ "description": "Admission when a new client asks for a different mode than the live\ndisplay. [`super::admission`] runs this before Welcome so `reject` is a\nhandshake error, not a half-built session.", "identifier": "ModeConflict" })
export type DisplayTarget = "own" | { readonly "monitor": string } & { readonly [x: string]: Schema.Json }
export const DisplayTarget = Schema.Union([Schema.Literal("own").annotate({ "description": "A virtual display the host creates for this device." }), Schema.StructWithRest(Schema.Struct({ "monitor": Schema.String.annotate({ "description": "A physical head, by connector (`DP-1`, `HDMI-A-2`)." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A physical head, by connector (`DP-1`, `HDMI-A-2`)." })], { mode: "oneOf" }).annotate({ "description": "What a device streams: a screen of its own, or one of the host's monitors by connector.\nJSON `\"own\"` or `{\"monitor\": \"HDMI-A-1\"}`.", "identifier": "DisplayTarget" })
export type SetBy = "device" | "console"
export const SetBy = Schema.Literals(["device", "console"]).annotate({ "description": "Who last wrote a device's pick: its `screen`, its `topology`, or both.", "identifier": "SetBy" })
export type Topology = "auto" | "extend" | "primary" | "exclusive"
export const Topology = Schema.Literals(["auto", "extend", "primary", "exclusive"]).annotate({ "description": "Host topology while managed virtual displays are up.", "identifier": "Topology" })
export type LayoutMode = "auto-row" | "manual"
export const LayoutMode = Schema.Literals(["auto-row", "manual"]).annotate({ "description": "Arrangement in desktop space. On Linux and Windows the arrangement pass places each display,\nand `/display/state` reads where it put them. A Mac takes no layout.", "identifier": "LayoutMode" })
export type Position = { readonly "x": number, readonly "y": number } & { readonly [x: string]: Schema.Json }
export const Position = Schema.StructWithRest(Schema.Struct({ "x": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "y": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Desktop-space offset (top-left origin).", "identifier": "Position" })
export type WorkspacePlacement = "own" | "current"
export const WorkspacePlacement = Schema.Literals(["own", "current"]).annotate({ "description": "Where a library launch's windows open on the streamed head.\n\nDefault `own`: the player gets the game on an empty workspace instead of\nthe operator's desk. Honoured only by the backends that can place a launch\n(`claim_workspace`); everywhere else a launch is always `current`.\n\n[`DisplayPolicy`] field, not part of [`EffectivePolicy`]: a preset never\nclobbers it. A library entry's own `on_window.workspace` outranks it.", "identifier": "WorkspacePlacement" })
export type Preset = "custom" | "default" | "gaming-rig" | "shared-desktop" | "hotdesk" | "workstation" | "play-together"
export const Preset = Schema.Literals(["custom", "default", "gaming-rig", "shared-desktop", "hotdesk", "workstation", "play-together"]).annotate({ "description": "Named bundle of the fields below. `Custom` uses the explicit fields;\nany other preset ignores them and expands ([`DisplayPolicy::effective`]).", "identifier": "Preset" })
export type ApiMonitorInfo = { readonly "connector": string, readonly "description": string, readonly "enabled": boolean, readonly "managed": boolean, readonly "mode": string, readonly "primary": boolean, readonly "scale": number, readonly "selected": boolean, readonly "x": number, readonly "y": number } & { readonly [x: string]: Schema.Json }
export const ApiMonitorInfo = Schema.StructWithRest(Schema.Struct({ "connector": Schema.String.annotate({ "description": "Connector (`DP-1`, `HDMI-A-2`) — the value `PUNKTFUNK_CAPTURE_MONITOR` takes." }), "description": Schema.String.annotate({ "description": "Picker label (`make model`, else the connector)." }), "enabled": Schema.Boolean.annotate({ "description": "Driven right now. Disabled heads stay listed so they are not missing from the picker." }), "managed": Schema.Boolean.annotate({ "description": "One of our virtual displays, not a real head. Best-effort on Sway, whose\n`HEADLESS-N` may be the operator's own." }), "mode": Schema.String.annotate({ "description": "`WIDTHxHEIGHT@HZ` of the current mode (size only when the refresh is unknown)." }), "primary": Schema.Boolean, "scale": Schema.Number.annotate({ "format": "double" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), "selected": Schema.Boolean.annotate({ "description": "True when the host-wide pin (`PUNKTFUNK_CAPTURE_MONITOR`, else the stored policy) names\nthis monitor." }), "x": Schema.Number.annotate({ "description": "Desktop-space top-left. Distinguishes two heads of the same size.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "y": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Physical monitor as the compositor reports it.", "identifier": "ApiMonitorInfo" })
export type ReleaseDisplayRequest = { readonly "slot"?: number | null } & { readonly [x: string]: Schema.Json }
export const ReleaseDisplayRequest = Schema.StructWithRest(Schema.Struct({ "slot": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Slot to release (see `state`); omit to release **all** kept displays." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Request body for `releaseDisplay`.", "identifier": "ReleaseDisplayRequest" })
export type ReleaseDisplayResult = { readonly "released": number } & { readonly [x: string]: Schema.Json }
export const ReleaseDisplayResult = Schema.StructWithRest(Schema.Struct({ "released": Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ReleaseDisplayResult" })
export type ApiDisplayInfo = { readonly "backend": string, readonly "client"?: string | null, readonly "display_index": number, readonly "expires_in_ms"?: number | null, readonly "group": number, readonly "identity_slot"?: number | null, readonly "mode": string, readonly "scale": number, readonly "sessions": number, readonly "slot": number, readonly "state": string, readonly "topology": string, readonly "x": number, readonly "y": number } & { readonly [x: string]: Schema.Json }
export const ApiDisplayInfo = Schema.StructWithRest(Schema.Struct({ "backend": Schema.String.annotate({ "description": "`pf-vdisplay`, `kwin`, …" }), "client": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "display_index": Schema.Number.annotate({ "description": "Ordinal within the group, acquire order, 0-based.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "expires_in_ms": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Milliseconds until a lingering display is torn down (absent when active/pinned)." })), "group": Schema.Number.annotate({ "description": "Shared-desktop group id; same group = one desktop.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "identity_slot": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Per-client identity slot (absent = shared/anonymous). Keys persistent config and manual layout." })), "mode": Schema.String.annotate({ "description": "`WIDTHxHEIGHT@HZ`." }), "scale": Schema.Number.annotate({ "description": "The compositor's scale for it: its desktop size is `mode` over this. 1 where positions\nare pixels (Windows) or a point is a pixel (macOS).", "format": "double" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), "sessions": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "slot": Schema.Number.annotate({ "description": "Stable-enough id for the `/display/release` `slot` argument.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "state": Schema.String.annotate({ "description": "`active` | `lingering` | `pinned`." }), "topology": Schema.String.annotate({ "description": "Group topology: `extend` | `primary` | `exclusive`." }), "x": Schema.Number.annotate({ "description": "Desktop-space top-left. On Linux, Windows and macOS where the host has read it, in\n`/display/monitors`' space; on gamescope, where the host computes it, in the group's own\nspace.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "y": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One live or kept virtual display.", "identifier": "ApiDisplayInfo" })
export type SharedScreenKind = "stream" | "monitor" | "new"
export const SharedScreenKind = Schema.Literals(["stream", "monitor", "new"]).annotate({ "identifier": "SharedScreenKind" })
export type ScreenRole = "only" | "main" | "second"
export const ScreenRole = Schema.Literals(["only", "main", "second"]).annotate({ "description": "How a device's own screen sits among the host's monitors: its `topology`, from its side.", "identifier": "ScreenRole" })
export type ScreenRow = { readonly "connector"?: string | null, readonly "enabled"?: boolean | null, readonly "id": string, readonly "in_use_by"?: string | null, readonly "label": string, readonly "mode"?: string | null, readonly "primary"?: boolean | null } & { readonly [x: string]: Schema.Json }
export const ScreenRow = Schema.StructWithRest(Schema.Struct({ "connector": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "enabled": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Driven now. A head another device's exclusive screen switched off is `false`." })), "id": Schema.String.annotate({ "description": "`own`, else the connector." }), "in_use_by": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The pairing label of the other device streaming this monitor, else null. Absent on `own`." })), "label": Schema.String.annotate({ "description": "The monitor's name (`make model`, else the connector). `Own screen` on the first row,\nwhich clients word themselves." }), "mode": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`WIDTHxHEIGHT@HZ` of the current mode." })), "primary": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One row of the screen picker. The first is always `own`; the rest are the host's heads.", "identifier": "ScreenRow" })
export type DownloadState = "queued" | "downloading" | "paused" | "installing" | "done" | "failed" | "cancelled"
export const DownloadState = Schema.Literals(["queued", "downloading", "paused", "installing", "done", "failed", "cancelled"]).annotate({ "identifier": "DownloadState" })
export type AccessWalk = { readonly "installing"?: boolean, readonly "path": string, readonly "percent"?: number | null, readonly "removing": boolean, readonly "seconds": number } & { readonly [x: string]: Schema.Json }
export const AccessWalk = Schema.StructWithRest(Schema.Struct({ "installing": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The emulator or cores the row asks for are installing; the grant follows." })), "path": Schema.String, "percent": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "How much of the install's download is in, once its size is known." })), "removing": Schema.Boolean.annotate({ "description": "The folder is being taken back, not opened." }), "seconds": Schema.Number.annotate({ "description": "How long it has been running.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One folder whose access is changing.", "identifier": "AccessWalk" })
export type EmulatorCopy = { readonly "config_root"?: string | null, readonly "cores"?: ReadonlyArray<string>, readonly "exe": string, readonly "kind": string, readonly "version"?: string | null } & { readonly [x: string]: Schema.Json }
export const EmulatorCopy = Schema.StructWithRest(Schema.Struct({ "config_root": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "cores": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "RetroArch: the libretro cores this copy has (`snes9x`)." })), "exe": Schema.String.annotate({ "description": "The program, or `flatpak run <app id>`." }), "kind": Schema.String.annotate({ "description": "`managed`, `flatpak`, `native` or `portable`." }), "version": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One copy of an emulator on this host.", "identifier": "EmulatorCopy" })
export type ManagedEmulator = { readonly "channel": string, readonly "exe": string, readonly "installed_at": string, readonly "release"?: string | null, readonly "version"?: string | null } & { readonly [x: string]: Schema.Json }
export const ManagedEmulator = Schema.StructWithRest(Schema.Struct({ "channel": Schema.String.annotate({ "description": "`flatpak`, `github` or `url`." }), "exe": Schema.String, "installed_at": Schema.String.annotate({ "description": "RFC 3339." }), "release": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "version": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What hermir installed, and from where.", "identifier": "ManagedEmulator" })
export type EmulatorRegistry = { readonly [x: string]: Schema.Json }
export const EmulatorRegistry = Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" })).annotate({ "description": "hermir's registry, as hermir writes it; its JSON Schema is hermir's own.", "identifier": "EmulatorRegistry" })
export type AdoptRequest = { readonly "exe": string, readonly "forget"?: boolean } & { readonly [x: string]: Schema.Json }
export const AdoptRequest = Schema.StructWithRest(Schema.Struct({ "exe": Schema.String.annotate({ "description": "The copy's program, absolute." }), "forget": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Forget the copy instead." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "AdoptRequest" })
export type ContentRequest = { readonly "files": ReadonlyArray<string>, readonly "kind": string, readonly "platform": string } & { readonly [x: string]: Schema.Json }
export const ContentRequest = Schema.StructWithRest(Schema.Struct({ "files": Schema.Array(Schema.String).annotate({ "description": "The add-on files: absolute under a folder the plugin was granted, or relative to its own\nstate folder." }), "kind": Schema.String.annotate({ "description": "`update` or `dlc`." }), "platform": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ContentRequest" })
export type EmulatorStep = { readonly "name"?: string | null, readonly "note"?: string | null, readonly "outcome": string, readonly "source"?: string | null, readonly "target": string } & { readonly [x: string]: Schema.Json }
export const EmulatorStep = Schema.StructWithRest(Schema.Struct({ "name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "note": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "outcome": Schema.String.annotate({ "description": "`applied`, `present`, `skipped`, `conflict` or `failed`." }), "source": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "target": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What one save or add-on step did.", "identifier": "EmulatorStep" })
export type FirmwareFileView = { readonly "known"?: boolean | null, readonly "md5": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const FirmwareFileView = Schema.StructWithRest(Schema.Struct({ "known": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "`true` a known good dump, `false` named right but not one, absent when no hashes are known." })), "md5": Schema.String, "name": Schema.String.annotate({ "description": "The file's name." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "FirmwareFileView" })
export type PrepareEmulatorRequest = { readonly "firmware_dir"?: string | null, readonly "platform"?: string | null } & { readonly [x: string]: Schema.Json }
export const PrepareEmulatorRequest = Schema.StructWithRest(Schema.Struct({ "firmware_dir": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "A folder whose files are that platform's firmware. From a plugin, a path relative to its\nown state directory (`firmware/ps2`); from the operator, an absolute path." })), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The platform about to play: a catalog id like `ps2`, or an alias (RomM slug, ES-DE\nfolder, libretro name). Without it only first-run questions are answered." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "PrepareEmulatorRequest" })
export type PreparedStep = { readonly "kind": string, readonly "note"?: string | null, readonly "outcome": string, readonly "target": string } & { readonly [x: string]: Schema.Json }
export const PreparedStep = Schema.StructWithRest(Schema.Struct({ "kind": Schema.String.annotate({ "description": "hermir's name for the step, like `first_run`, `firmware`, `firmware_install`,\n`config_root`, or `config` for the session's pads." }), "note": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "outcome": Schema.String.annotate({ "description": "`applied`, `present`, `skipped`, `conflict` or `failed`." }), "target": Schema.String.annotate({ "description": "The file the step is about." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "PreparedStep" })
export type RemoveEmulatorRequest = { readonly "purge"?: boolean } & { readonly [x: string]: Schema.Json }
export const RemoveEmulatorRequest = Schema.StructWithRest(Schema.Struct({ "purge": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Also delete the emulator's own data (config, saves). Refused, with nothing removed, for\nan emulator whose row says `purgeable: false`." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "RemoveEmulatorRequest" })
export type SaveUnitView = { readonly "files": number, readonly "kind": string, readonly "modified": number, readonly "name": string, readonly "shared": boolean, readonly "size": number, readonly "written_at_start": boolean } & { readonly [x: string]: Schema.Json }
export const SaveUnitView = Schema.StructWithRest(Schema.Struct({ "files": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "kind": Schema.String.annotate({ "description": "`save`, `memcard` or `state`." }), "modified": Schema.Number.annotate({ "description": "Its newest change, milliseconds since 1970.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "name": Schema.String.annotate({ "description": "The same on every machine; `.tar` ends a folder's." }), "shared": Schema.Boolean.annotate({ "description": "It holds every game's data at once (a shared memory card)." }), "size": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "written_at_start": Schema.Boolean.annotate({ "description": "The emulator writes an empty one when a game first starts." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One save unit on the best copy.", "identifier": "SaveUnitView" })
export type UnitRef = { readonly "kind": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const UnitRef = Schema.StructWithRest(Schema.Struct({ "kind": Schema.String.annotate({ "description": "`save`, `memcard` or `state`." }), "name": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "UnitRef" })
export type ExportedUnitView = { readonly "file": string, readonly "kind": string, readonly "md5": string, readonly "name": string, readonly "size": number } & { readonly [x: string]: Schema.Json }
export const ExportedUnitView = Schema.StructWithRest(Schema.Struct({ "file": Schema.String.annotate({ "description": "The file written, spelled the way the request spelled `dir`." }), "kind": Schema.String, "md5": Schema.String.annotate({ "description": "MD5, hex." }), "name": Schema.String, "size": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ExportedUnitView" })
export type ImportUnit = { readonly "file": string, readonly "kind": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const ImportUnit = Schema.StructWithRest(Schema.Struct({ "file": Schema.String.annotate({ "description": "The file to put back: relative to a plugin's own state folder, absolute for the operator." }), "kind": Schema.String, "name": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ImportUnit" })
export type Plane = "native" | "gamestream" | "web" | "local"
export const Plane = Schema.Literals(["native", "gamestream", "web", "local"]).annotate({ "description": "Origin plane. Every plane must emit; filtering is the consumer's job.", "identifier": "Plane" })
export type PresetRef = { readonly "id": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const PresetRef = Schema.StructWithRest(Schema.Struct({ "id": Schema.String, "name": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The settings preset a client dialled with ([`punktfunk_core::quic::SessionPreset`]). The\nid is the client's own and stable across a rename, so it is what a hook or plugin keys on\ntogether with the device fingerprint; the name is for people.", "identifier": "PresetRef" })
export type ProfileRef = { readonly "display_name": string, readonly "id": string } & { readonly [x: string]: Schema.Json }
export const ProfileRef = Schema.StructWithRest(Schema.Struct({ "display_name": Schema.String, "id": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A profile as events, status and hooks name it.", "identifier": "ProfileRef" })
export type DisconnectReason = "quit" | "timeout" | "error"
export const DisconnectReason = Schema.Literals(["quit", "timeout", "error"]).annotate({ "description": "`Quit` is the typed close; `Timeout` is transport idle; `Error` is everything else.", "identifier": "DisconnectReason" })
export type AudioEgress = { readonly "infilled": number, readonly "late": number, readonly "max_late_ms": number, readonly "reanchors": number, readonly "sent": number } & { readonly [x: string]: Schema.Json }
export const AudioEgress = Schema.StructWithRest(Schema.Struct({ "infilled": Schema.Number.annotate({ "description": "Frames synthesized over a capture hole. Wire continuity is not captured continuity.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "late": Schema.Number.annotate({ "description": "Departures a whole frame or more behind their slot.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "max_late_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "reanchors": Schema.Number.annotate({ "description": "Times the pacer fell far enough behind to forgive its debt and re-anchor.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "sent": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Audio egress for the whole session. Absent when the session had no audio plane.", "identifier": "AudioEgress" })
export type BitrateSpan = { readonly "adaptive_steps": number, readonly "avg_kbps": number, readonly "max_kbps": number, readonly "min_kbps": number } & { readonly [x: string]: Schema.Json }
export const BitrateSpan = Schema.StructWithRest(Schema.Struct({ "adaptive_steps": Schema.Number.annotate({ "description": "Times the target moved after the opening rate: adaptive-bitrate decisions, plus a\nrebuild re-resolving what it actually encodes.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "avg_kbps": Schema.Number.annotate({ "description": "Mean of the targets the session ran at, NOT weighted by how long each held.\nA rate held for a second counts as much as one held for an hour.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "max_kbps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "min_kbps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What the encoder's target did over the session. Absent when no encoder opened.", "identifier": "BitrateSpan" })
export type SessionEndReason = "local" | "game_exited" | "host_ended" | "host_error" | "lost" | "stopped_by_operator" | "stolen"
export const SessionEndReason = Schema.Literals(["local", "game_exited", "host_ended", "host_error", "lost", "stopped_by_operator", "stolen"]).annotate({ "description": "Why a session ended, in the client's own words\n([`punktfunk_core::client::PunktfunkEndReason`]) so both ends name the same end the\nsame way. The bytes match that ABI where the two overlap.\n\n[`Self::StoppedByOperator`] from a console stop and [`Self::Stolen`] close as code 0, which\nevery client reads as `host_ended`. A `stopped_by_operator` after an access expiry, an\nunpair, a power action or a closed profile closes with a typed reject code the client names.", "identifier": "SessionEndReason" })
export type GyroCadence = { readonly "samples": number, readonly "stalls": number } & { readonly [x: string]: Schema.Json }
export const GyroCadence = Schema.StructWithRest(Schema.Struct({ "samples": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "stalls": Schema.Number.annotate({ "description": "Gaps of 500 ms or more — the feed stopping, not jitter.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Client gyro arrival counts. Absent when no pad ever sent motion.", "identifier": "GyroCadence" })
export type InputCounts = { readonly "dropped": number, readonly "events": number, readonly "mic": number, readonly "rich": number } & { readonly [x: string]: Schema.Json }
export const InputCounts = Schema.StructWithRest(Schema.Struct({ "dropped": Schema.Number.annotate({ "description": "Offers the input queue refused because it was full. Not a wire loss.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "events": Schema.Number.annotate({ "description": "Keyboard, pointer and touch events.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "mic": Schema.Number.annotate({ "description": "Opus microphone frames.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "rich": Schema.Number.annotate({ "description": "Gamepad and stylus batches.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Client datagrams this session took, by class.\n\nCounted up to the moment the session was summarized: the reader task ends with the\nconnection, which closes after this, so a last straggler can fall outside.", "identifier": "InputCounts" })
export type GameEndReason = "exited" | "terminated"
export const GameEndReason = Schema.Literals(["exited", "terminated"]).annotate({ "identifier": "GameEndReason" })
export type RelayedEvent = { readonly "event"?: { readonly [x: string]: Schema.Json } | null, readonly "invite_knocks"?: number | null } & { readonly [x: string]: Schema.Json }
export const RelayedEvent = Schema.StructWithRest(Schema.Struct({ "event": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" })), Schema.Null]).annotate({ "description": "A `HostEvent`, as the `data:` of one frame." })), "invite_knocks": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "How many devices wait at the door's friend invites, for this host's status icon." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One event as another host's `GET /events` framed it. Wrapped, because a tagged union is no\nrequest body for every client generator.", "identifier": "RelayedEvent" })
export type EndGameRequest = { readonly "app_id"?: string | null, readonly "streaming"?: boolean } & { readonly [x: string]: Schema.Json }
export const EndGameRequest = Schema.StructWithRest(Schema.Struct({ "app_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Store-qualified id (`steam:570`); omit to reach every title." })), "streaming": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Also end games on a live session, not only games nobody is streaming." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "EndGameRequest" })
export type EndGameResult = { readonly "ended": number } & { readonly [x: string]: Schema.Json }
export const EndGameResult = Schema.StructWithRest(Schema.Struct({ "ended": Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "EndGameResult" })
export type HandoffRequest = { readonly "sdl_ignore": string, readonly "sdl_ignore_except": string, readonly "steam_gameid": string } & { readonly [x: string]: Schema.Json }
export const HandoffRequest = Schema.StructWithRest(Schema.Struct({ "sdl_ignore": Schema.String.annotate({ "description": "`SDL_GAMECONTROLLER_IGNORE_DEVICES` as Steam set it for the entry; empty when unset." }), "sdl_ignore_except": Schema.String.annotate({ "description": "`SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT` as Steam set it; empty when unset." }), "steam_gameid": Schema.String.annotate({ "description": "Steam's 64-bit game id of the entry (`SteamGameId`), in decimal.", "examples": ["12412508506844823552"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "HandoffRequest" })
export type HandoffAnswer = { readonly "app_id": string, readonly "command"?: string | null, readonly "cwd"?: string | null, readonly "env"?: { readonly [x: string]: string } | null, readonly "running"?: boolean, readonly "title": string, readonly "token": string } & { readonly [x: string]: Schema.Json }
export const HandoffAnswer = Schema.StructWithRest(Schema.Struct({ "app_id": Schema.String.annotate({ "description": "The title's library id, as `GET /status` lists it." }), "command": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "What `sh -c` runs. Absent when the title already runs." })), "cwd": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Always null: the command changes into its own directory." })), "env": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, Schema.String).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), Schema.Null]).annotate({ "description": "Set on top of Steam's environment for the game. Absent when the title already runs." })), "running": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Present and true when this host already runs the title." })), "title": Schema.String, "token": Schema.String.annotate({ "description": "What the reports name: `POST /game/handoff/{token}`. 64 hex. A `running` answer's\nnames nothing." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "HandoffAnswer" })
export type HandoffEvent = { readonly "event": "started", readonly "pid": number } & { readonly [x: string]: Schema.Json } | { readonly "code": number, readonly "event": "exited" } & { readonly [x: string]: Schema.Json }
export const HandoffEvent = Schema.Union([Schema.StructWithRest(Schema.Struct({ "event": Schema.Literal("started"), "pid": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The game's process, which `play` started." }), Schema.StructWithRest(Schema.Struct({ "code": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "event": Schema.Literal("exited") }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "That process exited with `code`. Before `started`: nothing started." })], { mode: "oneOf" }).annotate({ "description": "What `play` reports on a handoff.", "identifier": "HandoffEvent" })
export type LaunchGameRequest = { readonly "app_id": string } & { readonly [x: string]: Schema.Json }
export const LaunchGameRequest = Schema.StructWithRest(Schema.Struct({ "app_id": Schema.String.annotate({ "description": "Store-qualified library id (`steam:570`), as `GET /library` lists it." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "LaunchGameRequest" })
export type LaunchVia = "host" | "steam"
export const LaunchVia = Schema.Literals(["host", "steam"]).annotate({ "description": "How a game on the host's own screen starts.", "identifier": "LaunchVia" })
export type ApiActiveGpu = { readonly "backend": string, readonly "id": string, readonly "name": string, readonly "sessions": number, readonly "vendor": string } & { readonly [x: string]: Schema.Json }
export const ApiActiveGpu = Schema.StructWithRest(Schema.Struct({ "backend": Schema.String.annotate({ "description": "Label of the encode branch that opened, e.g. `nvenc`, `vaapi-native`, `vulkan`,\n`software`, `driver-amf`." }), "id": Schema.String.annotate({ "description": "Matches a `gpus` entry; empty when encoding on CPU/software." }), "name": Schema.String, "sessions": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "vendor": Schema.String.annotate({ "description": "`nvidia` | `amd` | `intel` | `other`." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "GPU live encode sessions are on now (not the next-session pick).", "identifier": "ApiActiveGpu" })
export type ApiGpu = { readonly "id": string, readonly "name": string, readonly "vendor": string, readonly "vram_mb": number } & { readonly [x: string]: Schema.Json }
export const ApiGpu = Schema.StructWithRest(Schema.Struct({ "id": Schema.String.annotate({ "description": "`vendorid-deviceid-occurrence` (hex PCI). Stable across reboot/driver; not an index or LUID.", "examples": ["10de-2c05-0"] }), "name": Schema.String.annotate({ "examples": ["NVIDIA GeForce RTX 5070 Ti"] }), "vendor": Schema.String.annotate({ "description": "`nvidia` | `amd` | `intel` | `other`." }), "vram_mb": Schema.Number.annotate({ "description": "0 when the platform does not expose dedicated VRAM.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Hardware GPU. Software/WARP adapters are never listed.", "identifier": "ApiGpu" })
export type ApiSelectedGpu = { readonly "id": string, readonly "name": string, readonly "source": string, readonly "vendor": string } & { readonly [x: string]: Schema.Json }
export const ApiSelectedGpu = Schema.StructWithRest(Schema.Struct({ "id": Schema.String, "name": Schema.String, "source": Schema.String.annotate({ "description": "`preference` | `env` | `auto` | `preference_missing` (manual pick absent → auto, still stream)." }), "vendor": Schema.String.annotate({ "description": "`nvidia` | `amd` | `intel` | `other`." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "GPU the next session opens on. A running session keeps the GPU it already opened.", "identifier": "ApiSelectedGpu" })
export type SetGpuPreference = { readonly "gpu_id"?: string | null, readonly "mode": string } & { readonly [x: string]: Schema.Json }
export const SetGpuPreference = Schema.StructWithRest(Schema.Struct({ "gpu_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Required for `manual`: a currently listed GPU `id`.", "examples": ["10de-2c05-0"] })), "mode": Schema.String.annotate({ "description": "`auto` (Windows: env pin, else max dedicated VRAM; Linux: the GPU the box's desktop\nrenders on) or `manual`.", "examples": ["manual"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SetGpuPreference" })
export type Health = { readonly "abi_version": number, readonly "status": string, readonly "version": string } & { readonly [x: string]: Schema.Json }
export const Health = Schema.StructWithRest(Schema.Struct({ "abi_version": Schema.Number.annotate({ "description": "`punktfunk-core` C ABI version.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "status": Schema.String.annotate({ "description": "Always `\"ok\"` when the host responds.", "examples": ["ok"] }), "version": Schema.String.annotate({ "description": "`punktfunk-host` crate version." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "Health" })
export type ApiCodec = "h264" | "hevc" | "av1" | "pyrowave"
export const ApiCodec = Schema.Literals(["h264", "hevc", "av1", "pyrowave"]).annotate({ "description": "Wire token is the stack's canonical codec name (`Codec::as_str`). `H265` serializes as `\"hevc\"`, not `\"h265\"`.", "identifier": "ApiCodec" })
export type PortMap = { readonly "audio"?: number, readonly "browser"?: number, readonly "control"?: number, readonly "http"?: number, readonly "https"?: number, readonly "mgmt": number, readonly "native"?: number, readonly "rtsp"?: number, readonly "seats"?: ReadonlyArray<number>, readonly "video"?: number } & { readonly [x: string]: Schema.Json }
export const PortMap = Schema.StructWithRest(Schema.Struct({ "audio": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "browser": Schema.optionalKey(Schema.Number.annotate({ "description": "UDP: the browser client's plane, while it is on.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "control": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "http": Schema.optionalKey(Schema.Number.annotate({ "description": "nvhttp plain HTTP (serverinfo, pairing). This and the five below: GameStream only.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "https": Schema.optionalKey(Schema.Number.annotate({ "description": "nvhttp mutual-TLS HTTPS (post-pairing).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "mgmt": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "native": Schema.optionalKey(Schema.Number.annotate({ "description": "UDP: the native stream port. Video, audio, control and the paired-device library.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "rtsp": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "seats": Schema.optionalKey(Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "UDP: each seat's stream port, while seats are on." })), "video": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Ports a client needs. Moonlight derives stream ports from HTTP; a control pane should not.\nA port the host does not serve right now is left out.", "identifier": "PortMap" })
export type PlayingApps = { readonly "apps": ReadonlyArray<string> } & { readonly [x: string]: Schema.Json }
export const PlayingApps = Schema.StructWithRest(Schema.Struct({ "apps": Schema.Array(Schema.String).annotate({ "description": "Lowercased app names, as the voice-chat app list matches them.", "examples": [["discord", "firefox"]] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "PlayingApps" })
export type SettingApply = "now" | "next_session" | "restart"
export const SettingApply = Schema.Literals(["now", "next_session", "restart"]).annotate({ "identifier": "SettingApply" })
export type SettingGroup = "streaming" | "video" | "audio" | "input" | "network" | "game_mode" | "session" | "seats" | "system"
export const SettingGroup = Schema.Literals(["streaming", "video", "audio", "input", "network", "game_mode", "session", "seats", "system"]).annotate({ "identifier": "SettingGroup" })
export type SettingKind = "bool" | "int" | "decimal" | "enum" | "text" | "list"
export const SettingKind = Schema.Literals(["bool", "int", "decimal", "enum", "text", "list"]).annotate({ "identifier": "SettingKind" })
export type SettingSource = "default" | "store" | "env" | "flag"
export const SettingSource = Schema.Literals(["default", "store", "env", "flag"]).annotate({ "identifier": "SettingSource" })
export type HostSettingsPatch = { readonly [x: string]: Schema.Json }
export const HostSettingsPatch = Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" })).annotate({ "description": "Setting id → new value; `null` returns a setting to its default.", "examples": [{ "clipboard": "text", "max_fps": null }] }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema", "identifier": "HostSettingsPatch" }))
export type HostTheme = { readonly "accent"?: string | null, readonly "mode"?: string | null, readonly "source"?: string | null } & { readonly [x: string]: Schema.Json }
export const HostTheme = Schema.StructWithRest(Schema.Struct({ "accent": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`#rrggbb`, or `null` when the desktop has no accent to report." })), "mode": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`light` | `dark`, or `null` when the desktop expresses no preference." })), "source": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Where the answer came from, for the console's \"Follow host — Windows\" line.\n`null` when nothing answered.", "examples": ["gnome"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The desktop's appearance, as far as this host can see it.", "identifier": "HostTheme" })
export type InviteDevice = { readonly "admitted_unix": number, readonly "code": string, readonly "connected": boolean, readonly "fingerprint": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const InviteDevice = Schema.StructWithRest(Schema.Struct({ "admitted_unix": Schema.Number.annotate({ "description": "When it was let in, in host unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "code": Schema.String.annotate({ "description": "The code of the certificate the device proved." }), "connected": Schema.Boolean.annotate({ "description": "It is in a session now, on this host or on a seat of its box." }), "fingerprint": Schema.String.annotate({ "description": "The device's name in the native clients list." }), "name": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A device an invite let in.", "identifier": "InviteDevice" })
export type KnockState = "waiting" | "approved"
export const KnockState = Schema.Literals(["waiting", "approved"]).annotate({ "identifier": "KnockState" })
export type InviteState = "connecting" | "registered" | "no_answer" | "host_outdated" | "server_outdated"
export const InviteState = Schema.Literals(["connecting", "registered", "no_answer", "host_outdated", "server_outdated"]).annotate({ "description": "Whether a friend who opens the link now can reach this host.", "identifier": "InviteState" })
export type CreateInvite = { readonly "expires_in_secs"?: number | null, readonly "grants"?: number | null, readonly "lifetime_secs"?: number | null, readonly "shares_screen"?: boolean | null, readonly "until_disconnect"?: boolean | null, readonly "until_invite_ends"?: boolean | null } & { readonly [x: string]: Schema.Json }
export const CreateInvite = Schema.StructWithRest(Schema.Struct({ "expires_in_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Seconds a device keeps its access, counted from when it is let in." })), "grants": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Grant mask for each device let in. Default: a controller only. Reserved bits are refused\n(400)." })), "lifetime_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(1).annotate({ "expected": "a value greater than or equal to 1" })).check(Schema.isLessThanOrEqualTo(604800).annotate({ "expected": "a value less than or equal to 604800" })), Schema.Null]).annotate({ "description": "Seconds until the invite ends. Default 86400, a day; 604800, seven days, at most.", "examples": [86400] })), "shares_screen": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "A device let in joins the stream that is live. While none is, it gets a screen of its own,\nand the host's monitors stay on. Default: true. Saved as the device's display settings when\nit is let in, unless it has some. `false` saves none: the host's own settings apply." })), "until_disconnect": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "End a device's access once it disconnects. Needs `grants` or `expires_in_secs`." })), "until_invite_ends": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "End a device's access with the invite. Default: true, unless `expires_in_secs` or\n`until_disconnect` ends it, and refused (400) beside those. `false` with neither is access\nwithout an end." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "How long the invite is open and what it gives. An empty body gives a controller only, for as\nlong as the invite, and shares the operator's stream.", "identifier": "CreateInvite" })
export type OpenInvitePath = { readonly "device": string, readonly "server": string, readonly "tag": string } & { readonly [x: string]: Schema.Json }
export const OpenInvitePath = Schema.StructWithRest(Schema.Struct({ "device": Schema.String.annotate({ "description": "The IPv4 address and port the device's connection to the box's host comes from.", "examples": ["198.51.100.20:40112"] }), "server": Schema.String.annotate({ "description": "The invite server's IPv4 address and port.", "examples": ["203.0.113.9:9770"] }), "tag": Schema.String.annotate({ "description": "The punch tag of the device's knock: 16 hex characters.", "examples": ["0011223344556677"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The invited device the box's host is about to send to this seat, and the invite server to ask.", "identifier": "OpenInvitePath" })
export type InvitePath = { readonly "addr": string } & { readonly [x: string]: Schema.Json }
export const InvitePath = Schema.StructWithRest(Schema.Struct({ "addr": Schema.String.annotate({ "description": "The IPv4 address and port the invite server sees this host's stream socket at. The device\nconnects there.", "examples": ["192.0.2.14:9779"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The path a seat's host opened for an invited device.", "identifier": "InvitePath" })
export type Artwork = { readonly "header"?: string | null, readonly "hero"?: string | null, readonly "logo"?: string | null, readonly "portrait"?: string | null } & { readonly [x: string]: Schema.Json }
export const Artwork = Schema.StructWithRest(Schema.Struct({ "header": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Steam `header.jpg` — the universal fallback." })), "hero": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Steam `library_hero.jpg`." })), "logo": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Steam `logo.png`." })), "portrait": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Steam `library_600x900.jpg`." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Cover art. The client prefers `portrait` for a grid and falls back to `header`\nwhen a title has no 600×900 capsule (common for older Steam apps).", "identifier": "Artwork" })
export type InstallState = "missing" | "installed"
export const InstallState = Schema.Literals(["missing", "installed"]).annotate({ "identifier": "InstallState" })
export type LaunchArg = { readonly "name": string, readonly "value": string } & { readonly [x: string]: Schema.Json }
export const LaunchArg = Schema.StructWithRest(Schema.Struct({ "name": Schema.String.annotate({ "description": "The parameter's name in the template." }), "value": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One named value: an `exec` template's `{param}`, or an `emulator` argument.", "identifier": "LaunchArg" })
export type GameOverrides = { readonly "beyond_screen"?: boolean, readonly "gamepad"?: string | null, readonly "hdr"?: boolean | null, readonly "hz"?: number, readonly "lines"?: number, readonly "name"?: string | null } & { readonly [x: string]: Schema.Json }
export const GameOverrides = Schema.StructWithRest(Schema.Struct({ "beyond_screen": Schema.optionalKey(Schema.Boolean.annotate({ "description": "`lines` also reaches a device whose screen is smaller, scaled down there." })), "gamepad": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "A controller by the Hello's name for it: `xbox360`, `dualsense`, `dualshock4`, `auto`, …\nThe host stores the name itself, so `ds` reads back as `dualsense`.", "examples": ["dualsense"] })), "hdr": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null])), "hz": Schema.optionalKey(Schema.Number.annotate({ "description": "Refresh rate in Hz, never above the device's screen.", "examples": [60], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(24).annotate({ "expected": "a value greater than or equal to 24" })).check(Schema.isLessThanOrEqualTo(240).annotate({ "expected": "a value less than or equal to 240" }))), "lines": Schema.optionalKey(Schema.Number.annotate({ "description": "Height in lines: 2160 for 4K. The width follows the device's aspect.", "examples": [1080], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(360).annotate({ "expected": "a value greater than or equal to 360" })).check(Schema.isLessThanOrEqualTo(4320).annotate({ "expected": "a value less than or equal to 4320" }))), "name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The shared override these values came from. A game's or source's own values have none.", "examples": ["1080p60 DualSense"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Stream settings this host sets for a game. A field left out is the device's to decide.", "identifier": "GameOverrides" })
export type GameRole = "game" | "launcher"
export const GameRole = Schema.Literals(["game", "launcher"]).annotate({ "description": "Presentation hint: ordinary title vs the launcher itself (Steam Big Picture,\nHeroic, Playnite fullscreen). A launcher entry launches, leases, and lists\nlike a game (design D4). Serde-default `game`; skipped when default so the\nwire is unchanged for entries that don't opt in.", "identifier": "GameRole" })
export type GameStats = { readonly "last_played_unix_ms": number, readonly "last_run_ms": number, readonly "launch_count": number, readonly "play_time_ms": number } & { readonly [x: string]: Schema.Json }
export const GameStats = Schema.StructWithRest(Schema.Struct({ "last_played_unix_ms": Schema.Number.annotate({ "description": "Unix ms of the most recent launch. Stamped at launch, so a game just started sorts first.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "last_run_ms": Schema.Number.annotate({ "description": "The run that started at `last_played_unix_ms`. Still growing while it runs.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "launch_count": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "play_time_ms": Schema.Number.annotate({ "description": "Every run added up.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One title's numbers. On the wire as `GameEntry.stats`; absent until the first launch.", "identifier": "GameStats" })
export type AgeStanding = "held" | "allowed"
export const AgeStanding = Schema.Literals(["held", "allowed"]).annotate({ "description": "How a profile's age limit treats a title.", "identifier": "AgeStanding" })
export type AccountStanding = "other" | "hidden"
export const AccountStanding = Schema.Literals(["other", "hidden"]).annotate({ "description": "Why the accounts of the profile in view leave a title out.", "identifier": "AccountStanding" })
export type ProfileValues = { readonly "overrides"?: boolean, readonly "picks"?: ReadonlyArray<string> } & { readonly [x: string]: Schema.Json }
export const ProfileValues = Schema.StructWithRest(Schema.Struct({ "overrides": Schema.optionalKey(Schema.Boolean.annotate({ "description": "`overrides` is the profile's: its entry for the game, or for the game's source." })), "picks": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The art slots the profile picked: `portrait`, `hero`, `logo`, `header`." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The values on a row that the profile in view (`as`) set itself.", "identifier": "ProfileValues" })
export type LauncherAccount = { readonly "id": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const LauncherAccount = Schema.StructWithRest(Schema.Struct({ "id": Schema.String.annotate({ "description": "The launcher's own stable id for it.", "examples": ["76561"] }), "name": Schema.String.annotate({ "description": "What the console calls it." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One account a plugin's launcher knows on this host.", "identifier": "LauncherAccount" })
export type AccountChoice = { readonly "chosen": ReadonlyArray<string> } & { readonly [x: string]: Schema.Json }
export const AccountChoice = Schema.StructWithRest(Schema.Struct({ "chosen": Schema.Array(Schema.String).annotate({ "description": "The account ids to play as; empty shows every account's titles." }).check(Schema.isUnique().annotate({ "expected": "an array with unique items" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "AccountChoice" })
export type AgeLimit = { readonly "allowed"?: ReadonlyArray<string>, readonly "limit"?: string | null } & { readonly [x: string]: Schema.Json }
export const AgeLimit = Schema.StructWithRest(Schema.Struct({ "allowed": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "Library ids shown whatever their rating. Kept while there is no limit." }).check(Schema.isUnique().annotate({ "expected": "an array with unique items" }))), "limit": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The strictest rating shown. Absent: no limit.", "examples": ["PEGI 12"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`library-age-limit.json`, and what the console reads and writes.", "identifier": "AgeLimit" })
export type AgeLimitInput = { readonly "limit"?: string | null } & { readonly [x: string]: Schema.Json }
export const AgeLimitInput = Schema.StructWithRest(Schema.Struct({ "limit": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The strictest rating to show, such as `PEGI 12`. `null` lifts the limit; leaving it out\nis refused.", "examples": ["PEGI 12"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "AgeLimitInput" })
export type AllowedToggle = { readonly "allowed": boolean } & { readonly [x: string]: Schema.Json }
export const AllowedToggle = Schema.StructWithRest(Schema.Struct({ "allowed": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "AllowedToggle" })
export type LibraryChange = { readonly "seq": number } & { readonly [x: string]: Schema.Json }
export const LibraryChange = Schema.StructWithRest(Schema.Struct({ "seq": Schema.Number.annotate({ "description": "The event's seq. Hand back the last one seen as `since`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One frame's payload: the seq it carries in `id:` too.", "identifier": "LibraryChange" })
export type AudioSessions = "all" | "owner" | "joined" | "launcher"
export const AudioSessions = Schema.Literals(["all", "owner", "joined", "launcher"]).annotate({ "description": "Which sessions hear a title's audio (`audio.sessions` on a custom entry).", "identifier": "AudioSessions" })
export type EnvMarker = { readonly "key": string, readonly "value"?: string | null } & { readonly [x: string]: Schema.Json }
export const EnvMarker = Schema.StructWithRest(Schema.Struct({ "key": Schema.String.annotate({ "examples": ["HEROIC_APP_NAME"] }), "value": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`None` matches key presence only — safe solely for one-game-at-a-time launchers." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Plugin-owned stores must name this on [`DetectHint`]; the host does not\nread the launcher's files. Heroic's `HEROIC_APP_NAME` is the only signal\nunder Proton.", "identifier": "EnvMarker" })
export type PrepCmd = { readonly "do": string, readonly "elevated"?: boolean, readonly "undo"?: string | null } & { readonly [x: string]: Schema.Json }
export const PrepCmd = Schema.StructWithRest(Schema.Struct({ "do": Schema.String.annotate({ "description": "Command run before launch. Same recipe and ownership checks as hook `run`; stdin is `{}`." }), "elevated": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Windows: `do` and `undo` run as administrator, as a hook's `elevated` does." })), "undo": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "After session end. Skipped when its `do` failed (it never took effect)." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Per-app prep (Sunshine `prep-cmd` parity): `do` runs synchronously before launch;\n`undo` runs at session end, reverse order, best-effort, including panic-unwind ([`PrepGuard`]).", "identifier": "PrepCmd" })
export type HiddenToggle = { readonly "hidden": boolean } & { readonly [x: string]: Schema.Json }
export const HiddenToggle = Schema.StructWithRest(Schema.Struct({ "hidden": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "HiddenToggle" })
export type HiddenState = { readonly "hidden": boolean, readonly "id": string } & { readonly [x: string]: Schema.Json }
export const HiddenState = Schema.StructWithRest(Schema.Struct({ "hidden": Schema.Boolean, "id": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "HiddenState" })
export type Matching = "exact" | "search"
export const Matching = Schema.Literals(["exact", "search"]).annotate({ "description": "How a source finds its games. A new source lands after the last one of its kind, exact first.", "identifier": "Matching" })
export type MetadataSourceUpdate = { readonly "enabled": boolean, readonly "id": string, readonly "replace": boolean } & { readonly [x: string]: Schema.Json }
export const MetadataSourceUpdate = Schema.StructWithRest(Schema.Struct({ "enabled": Schema.Boolean, "id": Schema.String, "replace": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One row of `PUT /library/metadata`. The array's order is the new order.", "identifier": "MetadataSourceUpdate" })
export type GameMeta = { readonly "age_ratings"?: ReadonlyArray<string>, readonly "description"?: string | null, readonly "developer"?: string | null, readonly "genres"?: ReadonlyArray<string>, readonly "platform"?: string | null, readonly "players"?: number | null, readonly "publisher"?: string | null, readonly "region"?: string | null, readonly "release_year"?: number | null, readonly "tags"?: ReadonlyArray<string> } & { readonly [x: string]: Schema.Json }
export const GameMeta = Schema.StructWithRest(Schema.Struct({ "age_ratings": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "What age boards gave the title: `PEGI 3`, `7`, `12`, `16`, `18`; `ESRB E`, `E10+`, `T`,\n`M`, `AO`; `USK 0`, `6`, `12`, `16`, `18`. Any other name is dropped. A profile's age\nlimit goes by them.", "examples": [["PEGI 12", "ESRB T"]] })), "description": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "developer": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "genres": Schema.optionalKey(Schema.Array(Schema.String)), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`\"PS2\"`, `\"Xbox 360\"`, `\"SNES\"`, … Installed-store scanners stamp `\"PC\"`;\n`GET /library?platform=` filters on it (case-insensitive).", "examples": ["PS2"] })), "players": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "publisher": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "region": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "release_year": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Year of first release — the granularity metadata sources agree on.", "examples": [2001] })), "tags": Schema.optionalKey(Schema.Array(Schema.String)) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Optional display metadata, `#[serde(flatten)]`-ed into [`GameEntry`].\n\nValues are free-form strings, not enums — emulation sources (RomM, EmuDeck,\nPlaynite) each have their own vocabulary and the host does not normalize it.", "identifier": "GameMeta" })
export type MetadataAccepted = { readonly "dropped": number, readonly "entries": number } & { readonly [x: string]: Schema.Json }
export const MetadataAccepted = Schema.StructWithRest(Schema.Struct({ "dropped": Schema.Number.annotate({ "description": "Values dropped because the host does not store them (non-`http(s)` art, overlong text)." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "entries": Schema.Number.annotate({ "description": "Entries the host kept." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "MetadataAccepted" })
export type MetadataRemoved = { readonly "removed": boolean } & { readonly [x: string]: Schema.Json }
export const MetadataRemoved = Schema.StructWithRest(Schema.Struct({ "removed": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "MetadataRemoved" })
export type OverrideEntry = { readonly "beyond_screen"?: boolean, readonly "gamepad"?: string | null, readonly "hdr"?: boolean | null, readonly "hz"?: number, readonly "lines"?: number, readonly "name"?: string | null, readonly "none"?: boolean, readonly "set"?: string | null } & { readonly [x: string]: Schema.Json }
export const OverrideEntry = Schema.StructWithRest(Schema.Struct({ "beyond_screen": Schema.optionalKey(Schema.Boolean.annotate({ "description": "`lines` also reaches a device whose screen is smaller, scaled down there." })), "gamepad": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "A controller by the Hello's name for it: `xbox360`, `dualsense`, `dualshock4`, `auto`, …\nThe host stores the name itself, so `ds` reads back as `dualsense`.", "examples": ["dualsense"] })), "hdr": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null])), "hz": Schema.optionalKey(Schema.Number.annotate({ "description": "Refresh rate in Hz, never above the device's screen.", "examples": [60], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(24).annotate({ "expected": "a value greater than or equal to 24" })).check(Schema.isLessThanOrEqualTo(240).annotate({ "expected": "a value less than or equal to 240" }))), "lines": Schema.optionalKey(Schema.Number.annotate({ "description": "Height in lines: 2160 for 4K. The width follows the device's aspect.", "examples": [1080], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(360).annotate({ "expected": "a value greater than or equal to 360" })).check(Schema.isLessThanOrEqualTo(4320).annotate({ "expected": "a value less than or equal to 4320" }))), "name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The shared override these values came from. A game's or source's own values have none.", "examples": ["1080p60 DualSense"] })), "none": Schema.optionalKey(Schema.Boolean.annotate({ "description": "A game's alone, with no other field: the device decides, and the source's entry is\nskipped. A source that sets nothing has no entry." })), "set": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "examples": ["a1b2c3d4e5f6"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A game's or a source's entry: `set` names a shared override, the fields are its own, or a\ngame's `none` opts out. Only one of the three; `{}` is no entry. `name` is the shared\noverride's alone.", "identifier": "OverrideEntry" })
export type OverrideSet = { readonly "beyond_screen"?: boolean, readonly "gamepad"?: string | null, readonly "hdr"?: boolean | null, readonly "hz"?: number, readonly "lines"?: number, readonly "name"?: string | null, readonly "id": string } & { readonly [x: string]: Schema.Json }
export const OverrideSet = Schema.StructWithRest(Schema.Struct({ "beyond_screen": Schema.optionalKey(Schema.Boolean.annotate({ "description": "`lines` also reaches a device whose screen is smaller, scaled down there." })), "gamepad": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "A controller by the Hello's name for it: `xbox360`, `dualsense`, `dualshock4`, `auto`, …\nThe host stores the name itself, so `ds` reads back as `dualsense`.", "examples": ["dualsense"] })), "hdr": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null])), "hz": Schema.optionalKey(Schema.Number.annotate({ "description": "Refresh rate in Hz, never above the device's screen.", "examples": [60], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(24).annotate({ "expected": "a value greater than or equal to 24" })).check(Schema.isLessThanOrEqualTo(240).annotate({ "expected": "a value less than or equal to 240" }))), "lines": Schema.optionalKey(Schema.Number.annotate({ "description": "Height in lines: 2160 for 4K. The width follows the device's aspect.", "examples": [1080], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(360).annotate({ "expected": "a value greater than or equal to 360" })).check(Schema.isLessThanOrEqualTo(4320).annotate({ "expected": "a value less than or equal to 4320" }))), "name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The shared override these values came from. A game's or source's own values have none.", "examples": ["1080p60 DualSense"] })), "id": Schema.String.annotate({ "examples": ["a1b2c3d4e5f6"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A shared override with its id: what create and update answer.", "identifier": "OverrideSet" })
export type OverrideSetPatch = { readonly "beyond_screen"?: boolean | null, readonly "gamepad"?: string | null, readonly "hdr"?: boolean | null, readonly "hz"?: number | null, readonly "lines"?: number | null, readonly "name"?: string | null } & { readonly [x: string]: Schema.Json }
export const OverrideSetPatch = Schema.StructWithRest(Schema.Struct({ "beyond_screen": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null])), "gamepad": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "hdr": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null])), "hz": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "lines": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`PUT /library/overrides/sets/{id}`: a field left out keeps its value, `null` clears it.", "identifier": "OverrideSetPatch" })
export type OverrideUsers = { readonly "games": number, readonly "sources": number } & { readonly [x: string]: Schema.Json }
export const OverrideUsers = Schema.StructWithRest(Schema.Struct({ "games": Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "sources": Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "How many entries named a deleted shared override. They are removed: those games and sources\ngo back to what the device decides.", "identifier": "OverrideUsers" })
export type PlatformCount = { readonly "count": number, readonly "platform": string } & { readonly [x: string]: Schema.Json }
export const PlatformCount = Schema.StructWithRest(Schema.Struct({ "count": Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "platform": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "How many titles a platform holds under a page's other filters.", "identifier": "PlatformCount" })
export type ArtPickInput = { readonly "kind": string, readonly "url"?: string | null } & { readonly [x: string]: Schema.Json }
export const ArtPickInput = Schema.StructWithRest(Schema.Struct({ "kind": Schema.String.annotate({ "description": "`portrait`, `hero`, `logo` or `header`.", "examples": ["portrait"] }), "url": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "An `http(s)` URL; `null` clears the pick." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`PUT /library/picks/{id}`.", "identifier": "ArtPickInput" })
export type ProviderRemoved = { readonly "removed": number } & { readonly [x: string]: Schema.Json }
export const ProviderRemoved = Schema.StructWithRest(Schema.Struct({ "removed": Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ProviderRemoved" })
export type DownloadsAccepted = { readonly "matched": number, readonly "unknown": number } & { readonly [x: string]: Schema.Json }
export const DownloadsAccepted = Schema.StructWithRest(Schema.Struct({ "matched": Schema.Number.annotate({ "description": "Rows naming one of the provider's titles." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "unknown": Schema.Number.annotate({ "description": "Rows naming a title the provider doesn't list (the report raced a reconcile)." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "DownloadsAccepted" })
export type RunningTitle = { readonly "external_id": string, readonly "pid"?: number | null } & { readonly [x: string]: Schema.Json }
export const RunningTitle = Schema.StructWithRest(Schema.Struct({ "external_id": Schema.String.annotate({ "description": "Same key the reconcile payload uses." }), "pid": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Pid the provider started, when it knows one. Re-resolved and pinned to start time\nbefore any signal; a stale or recycled pid contributes nothing." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "RunningTitle" })
export type ProviderRunningAccepted = { readonly "matched": number, readonly "ttl_s": number, readonly "unknown": number } & { readonly [x: string]: Schema.Json }
export const ProviderRunningAccepted = Schema.StructWithRest(Schema.Struct({ "matched": Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ttl_s": Schema.Number.annotate({ "description": "Seconds this report stays authoritative without being restated.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "unknown": Schema.Number.annotate({ "description": "Ignored because no such entry exists (report raced a reconcile)." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ProviderRunningAccepted" })
export type Layer = "box" | "profile"
export const Layer = Schema.Literals(["box", "profile"]).annotate({ "description": "Whose file a value came from.", "identifier": "Layer" })
export type SourceOrigin = "builtin" | "plugin"
export const SourceOrigin = Schema.Literals(["builtin", "plugin"]).annotate({ "description": "Origin of a [`ScannerInfo`]. This host emits only `Plugin`.", "identifier": "SourceOrigin" })
export type ScannerToggle = { readonly "enabled": boolean } & { readonly [x: string]: Schema.Json }
export const ScannerToggle = Schema.StructWithRest(Schema.Struct({ "enabled": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ScannerToggle" })
export type CaptureStage = { readonly "outcome": string, readonly "stage": string, readonly "took_ms": number } & { readonly [x: string]: Schema.Json }
export const CaptureStage = Schema.StructWithRest(Schema.Struct({ "outcome": Schema.String.annotate({ "description": "`applied` / `failed` / `unsupported` / `timed_out`." }), "stage": Schema.String.annotate({ "description": "`encoder_reset` / `swap_chain_reset` / `presentation_reset` / `driver_cycle`." }), "took_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One recovery rung of an episode.", "identifier": "CaptureStage" })
export type LogEntry = { readonly "level": string, readonly "msg": string, readonly "seq": number, readonly "target": string, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json }
export const LogEntry = Schema.StructWithRest(Schema.Struct({ "level": Schema.String.annotate({ "description": "`ERROR` | `WARN` | `INFO` | `DEBUG` | `TRACE`." }), "msg": Schema.String.annotate({ "description": "Formatted message; structured fields appended as `key=value`." }), "seq": Schema.Number.annotate({ "description": "Monotonic sequence number (1-based) — pass the last one back as the `after` cursor.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "target": Schema.String, "ts_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "LogEntry" })
export type NativeClient = { readonly "access_level"?: string | null, readonly "expires_unix"?: number | null, readonly "fingerprint": string, readonly "granted_unix"?: number | null, readonly "grants"?: number | null, readonly "key_algorithm"?: string, readonly "last_seen_unix"?: number | null, readonly "name": string, readonly "platform"?: string | null, readonly "preferred_pad_slot"?: number, readonly "until_disconnect": boolean } & { readonly [x: string]: Schema.Json }
export const NativeClient = Schema.StructWithRest(Schema.Struct({ "access_level": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`full` | `controller` | `view` | `custom`. Derived from `grants`;\nabsent only on hosts older than this field.", "examples": ["controller"] })), "expires_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "Absolute expiry, unix seconds on the host clock. `null` = permanent.\nAn expired device stays listed; it is just not authorized." })), "fingerprint": Schema.String.annotate({ "description": "Hex SHA-256 of the client certificate — the stable id." }), "granted_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "Last grant time, unix seconds. Display/audit only; never enforced." })), "grants": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "`GRANT_*` bits 0–8 (`0x100` is choosing its screen), as this host reads the record: an\nolder host's Full reads `0x1FF`, and `0xFF` is everything but the screen choice. `null`\nis a pre-grants record, which means full.", "examples": [1] })), "key_algorithm": Schema.optionalKey(Schema.String.annotate({ "description": "The algorithm of the key the device proves itself with: `p256`, `p384` or `mldsa87`. A\nhost of 1.0 or newer refuses a device on `p256`, which pairs again. Always sent; a host\nbefore 0.49 sends none.", "examples": ["mldsa87"] })), "last_seen_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "When the device last opened a session, unix seconds. `null` until its first session\non a host that records it." })), "name": Schema.String.annotate({ "examples": ["Living Room iPad"] }), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The OS the device last said it runs, such as `macos`, `ios`, `android`, `windows`,\n`linux`, or `web` for a browser. `null` until a client that states it connects.", "examples": ["android"] })), "preferred_pad_slot": Schema.optionalKey(Schema.Number.annotate({ "description": "Player slot this device's pads take, 0-based; `null` = whichever comes free.\nSet through `PUT /session/{id}/player` while the device streams.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "until_disconnect": Schema.Boolean.annotate({ "description": "The record is dropped when the device's last session ends, rather than at a clock\ntime. `expires_unix` may also be set; whichever comes first ends the grant." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "NativeClient" })
export type UpdateNativeAccess = { readonly "clear_expiry"?: boolean | null, readonly "expires_in_secs"?: number | null, readonly "grants"?: number | null, readonly "until_disconnect"?: boolean | null } & { readonly [x: string]: Schema.Json }
export const UpdateNativeAccess = Schema.StructWithRest(Schema.Struct({ "clear_expiry": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "`true` makes access permanent. Mutually exclusive with `expires_in_secs` (400)." })), "expires_in_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "New expiry from now, seconds. `0` expires now. Omit to keep current.\nMutually exclusive with `clear_expiry` (400).", "examples": [14400] })), "grants": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "New `GRANT_*` mask; reserved bits are 400. Omit to keep current grants.", "examples": [1] })), "until_disconnect": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Drop the record once the device's last session ends. Omit to keep the current setting." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Partial PATCH of a paired device's grants/expiry. Omitted fields keep their\ncurrent value.", "identifier": "UpdateNativeAccess" })
export type NativePairStatus = { readonly "armed": boolean, readonly "enabled": boolean, readonly "expires_in_secs"?: number | null, readonly "paired_clients": number, readonly "pin"?: string | null } & { readonly [x: string]: Schema.Json }
export const NativePairStatus = Schema.StructWithRest(Schema.Struct({ "armed": Schema.Boolean, "enabled": Schema.Boolean.annotate({ "description": "True when this process runs the native plane, as `serve` always does." }), "expires_in_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Seconds left in the window. `null` if disarmed, or armed with no expiry (CLI flag)." })), "paired_clients": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "pin": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "examples": ["1234"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Native pairing window. Unlike GameStream, the host mints the PIN (SPAKE2\nneeds it client-side first); the console displays it.", "identifier": "NativePairStatus" })
export type ArmNativePairing = { readonly "expires_in_secs"?: number | null, readonly "fingerprint"?: string | null, readonly "grants"?: number | null, readonly "ttl_secs"?: number | null, readonly "until_disconnect"?: boolean | null } & { readonly [x: string]: Schema.Json }
export const ArmNativePairing = Schema.StructWithRest(Schema.Struct({ "expires_in_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Access lifetime from now, seconds — not `ttl_secs`. Host stores the\nabsolute deadline. Omit for permanent (`grants` set) or preserved (neither).", "examples": [14400] })), "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Hex SHA-256 fingerprint that may consume this window. Omit for any\ndevice (trusted-LAN only).", "examples": ["9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"] })), "grants": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Grant mask for the device that completes the window. Reserved bits are\n400. Omit both access fields for full (new) or preserved (re-pair).", "examples": [1] })), "ttl_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Window length, seconds. Default 120; clamped to 15–600.", "examples": [120] })), "until_disconnect": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Drop the device's record once its last session ends, rather than at a clock time.\nCombines with `expires_in_secs`: whichever comes first ends the grant. Send it with an\naccess level, never alone (400) — like the other access fields it is part of a whole\nreplacement, so sending `grants` without it clears it." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ArmNativePairing" })
export type ApprovePending = { readonly "expires_in_secs"?: number | null, readonly "grants"?: number | null, readonly "name"?: string | null, readonly "until_disconnect"?: boolean | null } & { readonly [x: string]: Schema.Json }
export const ApprovePending = Schema.StructWithRest(Schema.Struct({ "expires_in_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Access lifetime from now, seconds. Host stores the absolute deadline.\nAlone: full control until then.", "examples": [14400] })), "grants": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Grant mask. Reserved bits are 400. Omit both access fields to keep\nstored access; `grants` alone is permanent.", "examples": [1] })), "name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Label; defaults to the name the device knocked with.", "examples": ["Living Room TV"] })), "until_disconnect": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Drop the device's record once its last session ends, rather than at a clock time.\nCombines with `expires_in_secs`: whichever comes first ends the grant. Send it with an\naccess level, never alone (400) — like the other access fields it is part of a whole\nreplacement, so sending `grants` without it clears it." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Approve body. `{}` keeps the knock name and, on re-approve, stored access\n(full/permanent on a first pairing).", "identifier": "ApprovePending" })
export type PendingCeremony = { readonly "fingerprint": string, readonly "peer_ip": string, readonly "uniqueid": string } & { readonly [x: string]: Schema.Json }
export const PendingCeremony = Schema.StructWithRest(Schema.Struct({ "fingerprint": Schema.String.annotate({ "examples": ["9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"] }), "peer_ip": Schema.String.annotate({ "examples": ["192.168.1.42"] }), "uniqueid": Schema.String.annotate({ "examples": ["0123456789ABCDEF"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One pairing handshake parked waiting for its PIN.", "identifier": "PendingCeremony" })
export type SubmitPin = { readonly "fingerprint": string, readonly "label"?: string | null, readonly "peer_ip": string, readonly "pin": string, readonly "uniqueid": string } & { readonly [x: string]: Schema.Json }
export const SubmitPin = Schema.StructWithRest(Schema.Struct({ "fingerprint": Schema.String, "label": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Name for this device, scrubbed like `PATCH /clients/{fp}` and stored once the pairing\ncompletes. Every Moonlight client names itself the same, so without one the device is\nlisted by fingerprint until somebody renames it.", "examples": ["Living Room TV"] })), "peer_ip": Schema.String, "pin": Schema.String.annotate({ "examples": ["1234"] }), "uniqueid": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "PIN plus the exact ceremony selected from `GET /pair`.", "identifier": "SubmitPin" })
export type AccessFailure = { readonly "error": string, readonly "path": string } & { readonly [x: string]: Schema.Json }
export const AccessFailure = Schema.StructWithRest(Schema.Struct({ "error": Schema.String.annotate({ "description": "What went wrong, as the installer said it." }), "path": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "An install a row asked for that did not land, until the row's next try or until another\ninstall of the same thing lands.", "identifier": "AccessFailure" })
export type Grant = { readonly "at": string, readonly "by": string, readonly "files"?: boolean, readonly "forms"?: ReadonlyArray<string>, readonly "network"?: boolean, readonly "path": string, readonly "write": boolean } & { readonly [x: string]: Schema.Json }
export const Grant = Schema.StructWithRest(Schema.Struct({ "at": Schema.String, "by": Schema.String, "files": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The folder and the files directly in it, nothing below. Its ACE lands at once however\nlarge the tree under it is, where a recursive one rewrites every file." })), "forms": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The plugin forms that handed this path over (`config`, `game:<entry id>`). A grant\nwith `by: \"form\"` goes when the last of them lets go." })), "network": Schema.optionalKey(Schema.Boolean.annotate({ "description": "A network folder, `path` its plain UNC spelling. Only the host reaches it, as the person\nsigned in on the host." })), "path": Schema.String, "write": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One root the operator granted, as recorded on disk. `at`/`by` are audit fields:\nRFC3339 and `console`/`cli`/`legacy`/`form` (a v1 entry has neither).", "identifier": "Grant" })
export type PendingRequest = { readonly "at": string, readonly "core"?: string | null, readonly "emulator"?: string | null, readonly "files"?: boolean, readonly "listener"?: string, readonly "listening"?: boolean, readonly "network"?: boolean, readonly "path": string, readonly "port"?: number, readonly "reason"?: string | null, readonly "saves"?: boolean, readonly "spelled"?: string | null, readonly "write": boolean } & { readonly [x: string]: Schema.Json }
export const PendingRequest = Schema.StructWithRest(Schema.Struct({ "at": Schema.String, "core": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "A libretro core to install into `path` (RetroArch's cores folder) first." })), "emulator": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "An emulator to install into `path` first: the operator's yes installs, then grants." })), "files": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The folder and the files directly in it, nothing below. See [`Grant::files`]." })), "listener": Schema.optionalKey(Schema.String.annotate({ "description": "That program's name, when it runs as this host's account." })), "listening": Schema.optionalKey(Schema.Boolean.annotate({ "description": "For a port row the operator lists: whether a program listens on that port right now.\nRead at listing ([`with_listeners`]), never stored, and never told to the plugin." })), "network": Schema.optionalKey(Schema.Boolean.annotate({ "description": "A network folder. See [`Grant::network`]." })), "path": Schema.String, "port": Schema.optionalKey(Schema.Number.annotate({ "description": "The plugin asks to connect to this TCP port on this computer's loopback, not for a\nfolder; `path` then spells it ([`port_path`]).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "reason": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "saves": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The plugin asks to read and restore emulator saves; `path` is the folder that grant lands on." })), "spelled": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "How the plugin spelled `path` when that goes through a link, through a mapped drive for a\nnetwork folder, or through a share name that leads to `path`. An allow records it in\n[`PluginAccess::links`]: on Windows a local link itself needs the runner's ACE." })), "write": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A path a plugin asked for that the operator has not answered yet.", "identifier": "PendingRequest" })
export type NetChangeOp = "mkdir" | "rename" | "remove"
export const NetChangeOp = Schema.Literals(["mkdir", "rename", "remove"]).annotate({ "identifier": "NetChangeOp" })
export type NetWritten = { readonly "size": number } & { readonly [x: string]: Schema.Json }
export const NetWritten = Schema.StructWithRest(Schema.Struct({ "size": Schema.Number.annotate({ "description": "The file's size after the write.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "NetWritten" })
export type NetEntry = { readonly "dir": boolean, readonly "mtime_ms": number, readonly "path": string, readonly "size": number } & { readonly [x: string]: Schema.Json }
export const NetEntry = Schema.StructWithRest(Schema.Struct({ "dir": Schema.Boolean, "mtime_ms": Schema.Number.annotate({ "description": "Last written, in milliseconds since 1970.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "path": Schema.String.annotate({ "description": "Relative to the listed folder, `/`-separated." }), "size": Schema.Number.annotate({ "description": "Bytes; 0 for a folder.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One file or folder below the listed one.", "identifier": "NetEntry" })
export type NetKind = "file" | "dir"
export const NetKind = Schema.Literals(["file", "dir"]).annotate({ "identifier": "NetKind" })
export type AccessPathRequest = { readonly "files"?: boolean, readonly "path": string, readonly "write"?: boolean } & { readonly [x: string]: Schema.Json }
export const AccessPathRequest = Schema.StructWithRest(Schema.Struct({ "files": Schema.optionalKey(Schema.Boolean.annotate({ "description": "`true` asks for the folder and the files directly in it, nothing below. On Windows this\nlands at once where a whole folder rewrites every file in its tree. Ignored with `write`." })), "path": Schema.String.annotate({ "description": "The directory the plugin wants, absolute on the host." }), "write": Schema.optionalKey(Schema.Boolean.annotate({ "description": "`true` asks for write access too; a grant is read-only unless the operator allows it." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "AccessPathRequest" })
export type AccessPathOutcome = { readonly "network"?: boolean, readonly "outcome": string, readonly "path": string } & { readonly [x: string]: Schema.Json }
export const AccessPathOutcome = Schema.StructWithRest(Schema.Struct({ "network": Schema.optionalKey(Schema.Boolean.annotate({ "description": "A network folder: the host reaches it as the person signed in on the host, and the\nplugin only through the host." })), "outcome": Schema.String, "path": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One path's answer: `granted`, `pending`, `denied`, `refused:<rule>`, or `unreachable`: a\ndrive letter nobody is signed in on the host to resolve.", "identifier": "AccessPathOutcome" })
export type DecisionInput = "allow" | "deny" | "forget"
export const DecisionInput = Schema.Literals(["allow", "deny", "forget"]).annotate({ "identifier": "DecisionInput" })
export type ReleaseRequest = { readonly "form": string, readonly "keep": ReadonlyArray<string> } & { readonly [x: string]: Schema.Json }
export const ReleaseRequest = Schema.StructWithRest(Schema.Struct({ "form": Schema.String.annotate({ "description": "The plugin form letting go, as named when it handed the paths over." }), "keep": Schema.Array(Schema.String).annotate({ "description": "Every path the form still hands over, as saved." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ReleaseRequest" })
export type PluginUiPublic = { readonly "config": boolean, readonly "game": boolean, readonly "icon"?: string | null, readonly "install": boolean, readonly "page": boolean, readonly "port": number } & { readonly [x: string]: Schema.Json }
export const PluginUiPublic = Schema.StructWithRest(Schema.Struct({ "config": Schema.Boolean.annotate({ "description": "See [`PluginUi::config`]." }), "game": Schema.Boolean.annotate({ "description": "See [`PluginUi::game`]." }), "icon": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "install": Schema.Boolean.annotate({ "description": "See [`PluginUi::install`]." }), "page": Schema.Boolean.annotate({ "description": "See [`PluginUi::page`]." }), "port": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Secret-free UI view for the listing. The secret never goes here.", "identifier": "PluginUiPublic" })
export type PluginLogLine = { readonly "level": string, readonly "msg": string, readonly "source": string, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json }
export const PluginLogLine = Schema.StructWithRest(Schema.Struct({ "level": Schema.String.annotate({ "description": "Normalized by [`crate::log_capture::LogRing::push_remote`]; unknown becomes INFO." }), "msg": Schema.String, "source": Schema.String, "ts_ms": Schema.Number.annotate({ "description": "Unix ms, kept verbatim — see [`crate::log_capture::LogRing::push_remote`].", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "PluginLogLine" })
export type PluginUi = { readonly "config"?: boolean, readonly "game"?: boolean, readonly "icon"?: string | null, readonly "install"?: boolean, readonly "page"?: boolean, readonly "port": number, readonly "secret": string } & { readonly [x: string]: Schema.Json }
export const PluginUi = Schema.StructWithRest(Schema.Struct({ "config": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Serves `GET/PUT /__config`, the plugin-wide settings form." })), "game": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Serves `GET/PUT /__game?entry=<id>`, a tab on each library entry's page." })), "icon": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "install": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Serves `POST /__install`: installs, pauses, cancels and removes its titles' files." })), "page": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Serves a page the console opens and lists in the nav. Absent means yes, as before the flag." })), "port": Schema.Number.annotate({ "description": "Loopback only — the host dials `127.0.0.1:<port>`; a registration cannot carry a hostname.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "secret": Schema.String.annotate({ "description": "Per-boot; the console proxy presents it as `Authorization: Bearer`. Rotated on plugin restart." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Request body only — carries the secret. [`PluginUiPublic`] is the response view.", "identifier": "PluginUi" })
export type UiCredential = { readonly "port": number, readonly "secret": string } & { readonly [x: string]: Schema.Json }
export const UiCredential = Schema.StructWithRest(Schema.Struct({ "port": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "secret": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The only shape that returns a secret. The console BFF denylists this lookup from the browser.", "identifier": "UiCredential" })
export type Home = "desktop" | "bigpicture"
export const Home = Schema.Literals(["desktop", "bigpicture"]).annotate({ "identifier": "Home" })
export type UsedBy = "device" | "desk"
export const UsedBy = Schema.Literals(["device", "desk"]).annotate({ "description": "A client that doesn't know a word reads the seat as in use and asks nothing.", "identifier": "UsedBy" })
export type SeatKind = "shared" | "desktop"
export const SeatKind = Schema.Literals(["shared", "desktop"]).annotate({ "description": "What a profile's seat is. A door places every profile on a seat, so a profile on the box's own\nsession has one too: the owner's.", "identifier": "SeatKind" })
export type SeatState = "ready" | "starting" | "stopped" | "occupied" | "unavailable"
export const SeatState = Schema.Literals(["ready", "starting", "stopped", "occupied", "unavailable"]).annotate({ "identifier": "SeatState" })
export type UnlockNeed = "none" | "password" | "key" | "pin" | "pin_key"
export const UnlockNeed = Schema.Literals(["none", "password", "key", "pin", "pin_key"]).annotate({ "description": "What a device sends with its connect to open a profile: a profile on a person's own Linux\naccount, or a locked one. A client that doesn't know a word reads it as `password`.", "identifier": "UnlockNeed" })
export type LockSummary = { readonly "failed_pins": number, readonly "locked": boolean, readonly "pin": boolean, readonly "shared_with"?: string | null } & { readonly [x: string]: Schema.Json }
export const LockSummary = Schema.StructWithRest(Schema.Struct({ "failed_pins": Schema.Number.annotate({ "description": "Wrong PINs in the last 15 minutes over all devices. At 10, PIN entry waits.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "locked": Schema.Boolean.annotate({ "description": "Only the devices on its list, and a device that brings its PIN, open it. Also `true` for\nevery profile while the lock file doesn't read." }), "pin": Schema.Boolean.annotate({ "description": "It has a PIN." }), "shared_with": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The owner profile whose lock opens it, for a profile that shares the owner's desktop:\nthe other fields are that lock's." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A profile's lock, as the profile list shows it.", "identifier": "LockSummary" })
export type DefaultProfile = { readonly "id"?: string | null } & { readonly [x: string]: Schema.Json }
export const DefaultProfile = Schema.StructWithRest(Schema.Struct({ "id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`null` is the owner." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`PUT /profiles/default`.", "identifier": "DefaultProfile" })
export type CheckLevel = "info" | "warning" | "error"
export const CheckLevel = Schema.Literals(["info", "warning", "error"]).annotate({ "description": "What a seat check found. An `error` stops seats from turning on.", "identifier": "CheckLevel" })
export type DoorChange = { readonly "on": boolean } & { readonly [x: string]: Schema.Json }
export const DoorChange = Schema.StructWithRest(Schema.Struct({ "on": Schema.Boolean.annotate({ "description": "`true` makes the box reachable without anyone logging in; `false` hands it back." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`PUT /profiles/door`.", "identifier": "DoorChange" })
export type DeskPadState = "desk" | "live" | "parked"
export const DeskPadState = Schema.Literals(["desk", "live", "parked"]).annotate({ "description": "Who has a controller now.", "identifier": "DeskPadState" })
export type DeskPadHolder = { readonly "profile"?: string | null } & { readonly [x: string]: Schema.Json }
export const DeskPadHolder = Schema.StructWithRest(Schema.Struct({ "profile": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The profile to give it to. `null` gives it back to this PC." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Who a controller goes to.", "identifier": "DeskPadHolder" })
export type DeskPadLabel = { readonly "label"?: string | null } & { readonly [x: string]: Schema.Json }
export const DeskPadLabel = Schema.StructWithRest(Schema.Struct({ "label": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The name to show. `null` or blank shows what the hardware calls itself again.", "examples": ["Couch puck"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A controller's name.", "identifier": "DeskPadLabel" })
export type SeatingPlatform = "windows" | "linux" | "other"
export const SeatingPlatform = Schema.Literals(["windows", "linux", "other"]).annotate({ "identifier": "SeatingPlatform" })
export type SeatingChange = { readonly "allow_rdp_from_network"?: boolean, readonly "enabled": boolean, readonly "prepare"?: boolean } & { readonly [x: string]: Schema.Json }
export const SeatingChange = Schema.StructWithRest(Schema.Struct({ "allow_rdp_from_network": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Leave Remote Desktop reachable from the network. Off keeps it on this machine." })), "enabled": Schema.Boolean, "prepare": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Windows Server: first install the Remote Desktop Session Host role and set licensing to\nPer User where they are missing. Installing the role can take minutes and asks for a\nrestart." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`PUT /profiles/seating`.", "identifier": "SeatingChange" })
export type SignedInKind = "for_now" | "stay" | "added" | "key"
export const SignedInKind = Schema.Literals(["for_now", "stay", "added", "key"]).annotate({ "description": "How a signed-in device gets back on.", "identifier": "SignedInKind" })
export type ProfileDeviceAdd = { readonly "fingerprint": string } & { readonly [x: string]: Schema.Json }
export const ProfileDeviceAdd = Schema.StructWithRest(Schema.Struct({ "fingerprint": Schema.String.annotate({ "description": "SHA-256 of a paired device's certificate, hex: a Punktfunk device or a Moonlight one." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`POST /profiles/{id}/devices`.", "identifier": "ProfileDeviceAdd" })
export type PlayingDevice = { readonly "fingerprint"?: string | null, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const PlayingDevice = Schema.StructWithRest(Schema.Struct({ "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "SHA-256 of the device's certificate, lowercase hex. Absent when its session matches no\nsingle paired device: it can't be kept, only warned about." })), "name": Schema.String.annotate({ "description": "The name it paired with, else the name its session gave." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A device playing as a profile now.", "identifier": "PlayingDevice" })
export type LockProfile = { readonly "devices"?: ReadonlyArray<string>, readonly "pin"?: string | null } & { readonly [x: string]: Schema.Json }
export const LockProfile = Schema.StructWithRest(Schema.Struct({ "devices": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "Paired devices, by certificate SHA-256 hex: the list it locks with, in place of any an\nearlier lock left. A profile already locked takes only devices it lets in." })), "pin": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "4 to 8 digits: its PIN from now. Absent keeps the PIN it has. A profile already locked\ntakes none.", "examples": ["2468"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`POST /profiles/{id}/lock`, optional.", "identifier": "LockProfile" })
export type ProfilePin = { readonly "pin": string } & { readonly [x: string]: Schema.Json }
export const ProfilePin = Schema.StructWithRest(Schema.Struct({ "pin": Schema.String.annotate({ "description": "4 to 8 digits.", "examples": ["2468"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`PUT /profiles/{id}/lock/pin`.", "identifier": "ProfilePin" })
export type UnlockChallenge = { readonly "challenge": string, readonly "device": string, readonly "profile"?: string, readonly "seat"?: string } & { readonly [x: string]: Schema.Json }
export const UnlockChallenge = Schema.StructWithRest(Schema.Struct({ "challenge": Schema.String.annotate({ "description": "32 random bytes, lowercase hex: good for one proof within two minutes.", "examples": ["9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"] }), "device": Schema.String.annotate({ "description": "The fingerprint this host knows the calling device by, 64 lowercase hex characters, as\nthe signed message names the device. It is that of the certificate the device paired\nwith, which isn't the one it calls with once it moved to ML-DSA-87.", "examples": ["2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae"] }), "profile": Schema.optionalKey(Schema.String.annotate({ "description": "The locked profile's id, as its signed message names it.", "examples": ["9a3f1c2b7e40"] })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "The seat's id, 32 lowercase hex characters, as the signed message names it.", "examples": ["0123456789abcdef0123456789abcdef"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`POST /profiles/{id}/unlock-challenge`: `seat` for a profile on a person's own Linux account,\n`profile` for a locked one, never both.", "identifier": "UnlockChallenge" })
export type GameOnNewLaunch = "keep" | "end"
export const GameOnNewLaunch = Schema.Literals(["keep", "end"]).annotate({ "description": "What to do with a title this client already has running when it launches a\n**different** one.\n\nA third axis, not a fourth [`GameOnSessionEnd`] value: that one is \"this\nsession is over\"; this one is \"the player asked for something else\". An\noperator who wants a game to survive a disconnect can still want it closed\nwhen they pick another title.\n\nScoped to this client's own launches, and only launches this host performed\n([`crate::launchreg`]). A game the player started at the machine was never\nrecorded, so this cannot close it.", "identifier": "GameOnNewLaunch" })
export type GameOnSessionEnd = "keep" | "on_quit" | "always"
export const GameOnSessionEnd = Schema.Literals(["keep", "on_quit", "always"]).annotate({ "description": "What to do with the launched game when its session ends.", "identifier": "GameOnSessionEnd" })
export type SessionAccessRequest = { readonly "grants"?: number, readonly "level"?: string | null } & { readonly [x: string]: Schema.Json }
export const SessionAccessRequest = Schema.StructWithRest(Schema.Struct({ "grants": Schema.optionalKey(Schema.Number.annotate({ "description": "Exact `GRANT_*` mask, for a level the three names do not cover. Reserved bits are 400.", "examples": [1], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "level": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`full` | `controller` | `view`. Ignored when `grants` is present.", "examples": ["controller"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionAccessRequest" })
export type SessionAccess = { readonly "grants": number, readonly "level": string } & { readonly [x: string]: Schema.Json }
export const SessionAccess = Schema.StructWithRest(Schema.Struct({ "grants": Schema.Number.annotate({ "description": "What now governs the session — the request ANDed with the pairing's mask.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "level": Schema.String.annotate({ "description": "`full` | `controller` | `view` | `custom`, derived from `grants`." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionAccess" })
export type SessionAudioRequest = { readonly "muted": boolean } & { readonly [x: string]: Schema.Json }
export const SessionAudioRequest = Schema.StructWithRest(Schema.Struct({ "muted": Schema.Boolean.annotate({ "description": "`true` stops audio leaving for this session." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionAudioRequest" })
export type PadFrame = { readonly "buttons": number, readonly "declared"?: string | null, readonly "device": string, readonly "left_trigger": number, readonly "ls_x": number, readonly "ls_y": number, readonly "pad": number, readonly "present": boolean, readonly "right_trigger": number, readonly "rs_x": number, readonly "rs_y": number, readonly "slot"?: number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json }
export const PadFrame = Schema.StructWithRest(Schema.Struct({ "buttons": Schema.Number.annotate({ "description": "`punktfunk_core::input::gamepad::BTN_*` mask, as applied.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "declared": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "What the client declared at arrival, when it declared one. Differs from `device`\nwhere the build cannot construct that kind and folded it into one it can." })), "device": Schema.String.annotate({ "description": "The virtual controller the host built: `xbox360`, `dualsense`, `steamdeck`, …" }), "left_trigger": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ls_x": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "ls_y": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "pad": Schema.Number.annotate({ "description": "Wire index — the number this client gave the pad.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "present": Schema.Boolean.annotate({ "description": "`false` is the unplug frame: the host holds no device at this index any more." }), "right_trigger": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "rs_x": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "rs_y": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "slot": Schema.optionalKey(Schema.Number.annotate({ "description": "Host-wide OS slot — the identity every per-pad host resource is named by\n(mailbox, `SwDeviceCreate` instance, pairing MAC). Absent before the first\nframe builds the device.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds ([`crate::events::HostEvent`] convention).", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One pad's whole state as the host holds it — the `data:` of one SSE frame.\n\nWhole state, not a delta: a page that attaches mid-press draws what is held without\nreplaying history, and the console derives its event log by diffing consecutive frames.", "identifier": "PadFrame" })
export type SessionPlayerRequest = { readonly "share"?: boolean, readonly "slot"?: number } & { readonly [x: string]: Schema.Json }
export const SessionPlayerRequest = Schema.StructWithRest(Schema.Struct({ "share": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Join `slot`'s controller with whoever holds it, for this session only. Ignored\nwithout a `slot`." })), "slot": Schema.optionalKey(Schema.Number.annotate({ "description": "Player slot, 0-based: `0` is Player 1. Omit or `null` to hand the session\nback to the first-free claim.", "examples": [1], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionPlayerRequest" })
export type SessionPlayer = { readonly "pads": ReadonlyArray<number>, readonly "reserved": boolean, readonly "share": boolean, readonly "slot"?: number } & { readonly [x: string]: Schema.Json }
export const SessionPlayer = Schema.StructWithRest(Schema.Struct({ "pads": Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "OS pad slots the session holds right now. A pad already built keeps its slot\nuntil it re-plugs, so this can still name the old player for a moment." }), "reserved": Schema.Boolean.annotate({ "description": "`false` = another live session asked for that slot first and keeps it; this\nsession stays on the first-free claim. Always `true` for a share." }), "share": Schema.Boolean.annotate({ "description": "The session's pads share `slot`'s controller." }), "slot": Schema.optionalKey(Schema.Number.annotate({ "description": "The pick now stored for this session.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionPlayer" })
export type LinkShape = "auto" | "wake"
export const LinkShape = Schema.Literals(["auto", "wake"]).annotate({ "description": "How the client asked for its frames: paced, or the wake shape (a small first group and a\ngap on every frame).", "identifier": "LinkShape" })
export type CaptureMeta = { readonly "client": string, readonly "codec": string, readonly "duration_ms": number, readonly "encoder_backend"?: string, readonly "fps": number, readonly "gpu"?: string, readonly "height": number, readonly "id": string, readonly "kind": string, readonly "sample_count": number, readonly "started_unix_ms": number, readonly "truncated"?: boolean, readonly "width": number } & { readonly [x: string]: Schema.Json }
export const CaptureMeta = Schema.StructWithRest(Schema.Struct({ "client": Schema.String.annotate({ "description": "Fingerprint prefix, or `\"\"` if unknown." }), "codec": Schema.String.annotate({ "description": "`\"h264\" | \"hevc\" | \"av1\" | \"pyrowave\"`." }), "duration_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "encoder_backend": Schema.optionalKey(Schema.String.annotate({ "description": "Backend that actually opened (`\"nvenc\"`, `\"vaapi\"`, `\"vulkan\"`, `\"amf\"`,\n`\"qsv\"`, `\"software\"`, …), from `pf_gpu::active()`. Stage timings are\nunreadable without it. `\"\"` if nothing was streaming at registration." })), "fps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "gpu": Schema.optionalKey(Schema.String.annotate({ "description": "GPU name from `pf_gpu::active()`, or `\"\"`." })), "height": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "id": Schema.String.annotate({ "description": "Filename stem, e.g. `2026-06-26T20-14-03Z_5120x1440`." }), "kind": Schema.String.annotate({ "description": "`\"native\" | \"gamestream\" | \"web\"`." }), "sample_count": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "started_unix_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "truncated": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The sample cap was hit: samples past it were dropped and the start kept." })), "width": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Filename stem plus negotiated mode/codec/client. On-disk head;\n[`StatsRecorder::list`] returns this without the sample body.", "identifier": "CaptureMeta" })
export type StageTiming = { readonly "name": string, readonly "p50_us": number, readonly "p99_us": number } & { readonly [x: string]: Schema.Json }
export const StageTiming = Schema.StructWithRest(Schema.Struct({ "name": Schema.String.annotate({ "description": "Pipeline order, named per path. Linux native: `queue capture submit encode send`.\nWindows driver: `pool encode ipc copy send`, or `driver copy send` from a driver that\ndoes not stamp its slots. GameStream: `capture encode packetize send send_spread`, with\nthe same two driver sets on Windows." }), "p50_us": Schema.Number.annotate({ "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), "p99_us": Schema.Number.annotate({ "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One stage's p50/p99 in an aggregation window (microseconds).", "identifier": "StageTiming" })
export type StatsStatus = { readonly "armed": boolean, readonly "elapsed_ms": number, readonly "kind": string, readonly "sample_count": number, readonly "started_unix_ms": number } & { readonly [x: string]: Schema.Json }
export const StatsStatus = Schema.StructWithRest(Schema.Struct({ "armed": Schema.Boolean, "elapsed_ms": Schema.Number.annotate({ "description": "Host monotonic elapsed ms (`0` if idle). Do not subtract `started_unix_ms`\nfrom the console's wall clock — that clock may be skewed.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "kind": Schema.String.annotate({ "description": "`\"native\" | \"gamestream\" | \"web\"`, or `\"\"` if idle." }), "sample_count": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "started_unix_ms": Schema.Number.annotate({ "description": "Unix start of the in-progress capture (`0` if idle).", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "In-progress capture, as the management API reports it.", "identifier": "StatsStatus" })
export type AudioWiring = { readonly "last_resort": boolean, readonly "loopback"?: string | null, readonly "mic"?: string | null, readonly "mic_withheld": boolean, readonly "narrowing"?: string | null, readonly "readiness": string } & { readonly [x: string]: Schema.Json }
export const AudioWiring = Schema.StructWithRest(Schema.Struct({ "last_resort": Schema.Boolean.annotate({ "description": "Loopback is the degraded last resort; desktop audio may be silent until endpoints change." }), "loopback": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Desktop-audio loopback friendly name; absent = unavailable." })), "mic": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Virtual-mic write-target friendly name; absent = unavailable." })), "mic_withheld": Schema.Boolean.annotate({ "description": "Mic withheld so game audio keeps the only working sink." }), "narrowing": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Why the chosen loopback endpoint NARROWS the desktop mix (rate/channels), when it does." })), "readiness": Schema.String.annotate({ "description": "`full` | `audio_only` | `mic_only` | `none`.", "examples": ["full"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Windows audio wiring: which endpoint carries each role. Names are the Sound-settings friendly names.", "identifier": "AudioWiring" })
export type Phase = "admitted" | "negotiating" | "bring_up" | "streaming" | "ending" | "done"
export const Phase = Schema.Literals(["admitted", "negotiating", "bring_up", "streaming", "ending", "done"]).annotate({ "description": "Where a session is. It only moves forward; `/status` reports it per row.", "identifier": "Phase" })
export type TopologyTransaction = { readonly "outcome": string, readonly "reason": string, readonly "took_ms": number } & { readonly [x: string]: Schema.Json }
export const TopologyTransaction = Schema.StructWithRest(Schema.Struct({ "outcome": Schema.String.annotate({ "description": "`changed` / `unchanged` / `unknown`." }), "reason": Schema.String.annotate({ "description": "`acquire-isolate` / `exclusive-reassert` / …" }), "took_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One topology transaction as the display actor recorded it.", "identifier": "TopologyTransaction" })
export type GameOutcome = { readonly "code": string, readonly "params": { readonly [x: string]: string } } & { readonly [x: string]: Schema.Json }
export const GameOutcome = Schema.StructWithRest(Schema.Struct({ "code": Schema.String.annotate({ "description": "The host message's id (`launch_*`).", "examples": ["launch_download_failed"] }), "params": Schema.Record(Schema.String, Schema.String).annotate({ "description": "The values of that message's placeholders, by name." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Why a launch did not start, as a host message the client words.", "identifier": "GameOutcome" })
export type SteamEntry = { readonly "art": ReadonlyArray<string>, readonly "id": string, readonly "platform"?: string | null, readonly "source": string, readonly "title": string } & { readonly [x: string]: Schema.Json }
export const SteamEntry = Schema.StructWithRest(Schema.Struct({ "art": Schema.Array(Schema.String).annotate({ "description": "The art the host has for it: `portrait`, `hero`, `logo`, `header`." }), "id": Schema.String, "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The platform as the library has it." })), "source": Schema.String, "title": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SteamEntry" })
export type SteamSource = { readonly "games": number, readonly "id": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const SteamSource = Schema.StructWithRest(Schema.Struct({ "games": Schema.Number.annotate({ "description": "Its titles in `entries`." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "id": Schema.String.annotate({ "description": "The source's id, as each entry's `source` names it.", "examples": ["rom-manager"] }), "name": Schema.String.annotate({ "examples": ["ROM Manager"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SteamSource" })
export type SteamEntries = { readonly "entries"?: { readonly [x: string]: number }, readonly "own"?: ReadonlyArray<number>, readonly "version": number } & { readonly [x: string]: Schema.Json }
export const SteamEntries = Schema.StructWithRest(Schema.Struct({ "entries": Schema.optionalKey(Schema.Record(Schema.String, Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "Library id → the 32-bit app id of that title's own Steam entry." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "own": Schema.optionalKey(Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "Every other entry the plugin made: the Punktfunk ones and the per-game stream ones." })), "version": Schema.Number.annotate({ "description": "Always 1.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The map, as stored and as `PUT /steam/entries` takes it.", "identifier": "SteamEntries" })
export type HostFacts = { readonly "platform": string, readonly "version": string } & { readonly [x: string]: Schema.Json }
export const HostFacts = Schema.StructWithRest(Schema.Struct({ "platform": Schema.String.annotate({ "description": "`linux` / `windows` / `macos`." }), "version": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The console greys out rows this host cannot install.", "identifier": "HostFacts" })
export type CatalogEntry = { readonly "author": string, readonly "blocked"?: string | null, readonly "categories": ReadonlyArray<string>, readonly "compatible": boolean, readonly "description": string, readonly "detected"?: boolean | null, readonly "homepage"?: string | null, readonly "icon"?: string | null, readonly "id": string, readonly "incompatible_reason"?: string | null, readonly "installed_version"?: string | null, readonly "license"?: string | null, readonly "min_host"?: string | null, readonly "pkg": string, readonly "platforms": ReadonlyArray<string>, readonly "reviewed_at"?: string | null, readonly "source": string, readonly "tier": string, readonly "title": string, readonly "update_available": boolean, readonly "version": string } & { readonly [x: string]: Schema.Json }
export const CatalogEntry = Schema.StructWithRest(Schema.Struct({ "author": Schema.String, "blocked": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Revocation of the catalogued version; listed, never offered quietly." })), "categories": Schema.Array(Schema.String).annotate({ "description": "Browse filters; the Game-sources add-rail is exactly the `library` entries." }), "compatible": Schema.Boolean, "description": Schema.String, "detected": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Host-side existence probe for the launcher this plugin scans. `null` = no probe for this\nplatform (unknown, not \"not installed\")." })), "homepage": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "icon": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "id": Schema.String, "incompatible_reason": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "installed_version": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "license": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "min_host": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "pkg": Schema.String, "platforms": Schema.Array(Schema.String), "reviewed_at": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "When unom reviewed this exact tarball (built-in source only)." })), "source": Schema.String, "tier": Schema.String.annotate({ "description": "`verified` (built-in) or `external` (operator-added). Never `unverified`: those come from a\nraw spec and are not listed." }), "title": Schema.String, "update_available": Schema.Boolean, "version": Schema.String.annotate({ "description": "The one installable version this entry pins." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "CatalogEntry" })
export type SourceView = { readonly "builtin": boolean, readonly "entry_count": number, readonly "error"?: string | null, readonly "fetched_at"?: number | null, readonly "name": string, readonly "public_key"?: string | null, readonly "signed": boolean, readonly "stale": boolean, readonly "url": string } & { readonly [x: string]: Schema.Json }
export const SourceView = Schema.StructWithRest(Schema.Struct({ "builtin": Schema.Boolean.annotate({ "description": "Built-in `unom`: not editable, not removable; only its entries may be `verified`." }), "entry_count": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "fetched_at": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Unix seconds of the cached index, if any." })), "name": Schema.String, "public_key": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "signed": Schema.Boolean.annotate({ "description": "Unsigned sources still serve; the console flags them." }), "stale": Schema.Boolean.annotate({ "description": "Last refresh missed; entries still install — the pin travelled with the entry." }), "url": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SourceView" })
export type InstallRequest = { readonly "accept_unverified"?: boolean, readonly "id"?: string | null, readonly "source"?: string | null, readonly "spec"?: string | null } & { readonly [x: string]: Schema.Json }
export const InstallRequest = Schema.StructWithRest(Schema.Struct({ "accept_unverified": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Required with [`Self::spec`]. Without it the API refuses; a caller cannot skip the\nunverified decision." })), "id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "With [`Self::source`]: catalogued install." })), "source": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "With [`Self::id`]: catalogued install." })), "spec": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Raw spec (`@scope/name`, `@scope/name@1.2.3`, https tarball or git+https). Nothing reviewed\nit and nothing pins it." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Catalog `{source, id}` or a raw `spec` the operator owns.", "identifier": "InstallRequest" })
export type JobRef = { readonly "job": string } & { readonly [x: string]: Schema.Json }
export const JobRef = Schema.StructWithRest(Schema.Struct({ "job": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "JobRef" })
export type InstalledView = { readonly "blocked"?: string | null, readonly "entry_id"?: string | null, readonly "installed_at"?: string | null, readonly "pkg": string, readonly "plugin_id"?: string | null, readonly "running": boolean, readonly "source"?: string | null, readonly "takes_ports"?: boolean, readonly "tier": string, readonly "title"?: string | null, readonly "update_available"?: string | null, readonly "version"?: string | null } & { readonly [x: string]: Schema.Json }
export const InstalledView = Schema.StructWithRest(Schema.Struct({ "blocked": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Revocation of the installed version. Reported, never auto-removed." })), "entry_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "installed_at": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "pkg": Schema.String, "plugin_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Key for `GET /plugins`." })), "running": Schema.Boolean, "source": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "takes_ports": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The plugin uses the network on a host that can forward it a port of this computer\n(Linux, macOS): the console offers to allow one." })), "tier": Schema.String.annotate({ "description": "Install-time tier; unverified stays unverified after the dialog is gone." }), "title": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "update_available": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Catalog version when newer than installed (a version string, not a bool)." })), "version": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "InstalledView" })
export type State = "running" | "done" | "failed"
export const State = Schema.Literals(["running", "done", "failed"]).annotate({ "identifier": "State" })
export type RuntimeView = { readonly "detail"?: string | null, readonly "enabled": boolean, readonly "installed": boolean, readonly "principal"?: string | null, readonly "running": boolean, readonly "unit": string } & { readonly [x: string]: Schema.Json }
export const RuntimeView = Schema.StructWithRest(Schema.Struct({ "detail": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "enabled": Schema.Boolean, "installed": Schema.Boolean, "principal": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Windows: the account the task runs as." })), "running": Schema.Boolean, "unit": Schema.String.annotate({ "description": "systemd unit or scheduled-task name." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "RuntimeView" })
export type RuntimeRequest = { readonly "enabled": boolean } & { readonly [x: string]: Schema.Json }
export const RuntimeRequest = Schema.StructWithRest(Schema.Struct({ "enabled": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "RuntimeRequest" })
export type SourceInput = { readonly "public_key"?: string | null, readonly "url": string } & { readonly [x: string]: Schema.Json }
export const SourceInput = Schema.StructWithRest(Schema.Struct({ "public_key": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`ed25519:<base64>`. Omitted ⇒ an unsigned source (accepted, flagged everywhere)." })), "url": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SourceInput" })
export type UninstallRequest = { readonly "pkg": string } & { readonly [x: string]: Schema.Json }
export const UninstallRequest = Schema.StructWithRest(Schema.Struct({ "pkg": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "UninstallRequest" })
export type ApplyRequest = { readonly "force"?: boolean } & { readonly [x: string]: Schema.Json }
export const ApplyRequest = Schema.StructWithRest(Schema.Struct({ "force": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Apply even with a live stream (the stream drops when the host restarts)." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ApplyRequest" })
export type UpdateJobInfo = { readonly "received_bytes": number, readonly "stage": string, readonly "started_unix": number, readonly "target_version": string, readonly "total_bytes"?: number | null } & { readonly [x: string]: Schema.Json }
export const UpdateJobInfo = Schema.StructWithRest(Schema.Struct({ "received_bytes": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "stage": Schema.String.annotate({ "description": "`downloading` | `verifying` | `applying` | `restarting`." }), "started_unix": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "target_version": Schema.String, "total_bytes": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "In-process apply, or a leftover installer that has not resolved yet.", "identifier": "UpdateJobInfo" })
export type UpdateResultInfo = { readonly "error"?: string | null, readonly "error_code"?: string | null, readonly "error_params"?: { readonly [x: string]: string } | null, readonly "finished_unix": number, readonly "from": string, readonly "log_path"?: string | null, readonly "ok": boolean, readonly "stage"?: string | null, readonly "staged"?: boolean, readonly "to": string } & { readonly [x: string]: Schema.Json }
export const UpdateResultInfo = Schema.StructWithRest(Schema.Struct({ "error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "error_code": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The failure in words, as the host message `hostupdate_<error_code>` with `from`, `to`\nand `error_params`; `error` keeps the detail." })), "error_params": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, Schema.String).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), Schema.Null]).annotate({ "description": "The values of that message's other placeholders, by name." })), "finished_unix": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "from": Schema.String, "log_path": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "ok": Schema.Boolean, "stage": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Failed stage; absent on success." })), "staged": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Applied; activates on the next reboot (rpm-ostree)." })), "to": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Last apply outcome. Survives the host's own restart.", "identifier": "UpdateResultInfo" })
export type UpdateManifestInfo = { readonly "notes_url": string, readonly "published_at": string, readonly "serial": number, readonly "stale": boolean, readonly "version": string } & { readonly [x: string]: Schema.Json }
export const UpdateManifestInfo = Schema.StructWithRest(Schema.Struct({ "notes_url": Schema.String.annotate({ "description": "Forge-pinned by the manifest validator." }), "published_at": Schema.String.annotate({ "description": "RFC-3339; display only, never compared." }), "serial": Schema.Number.annotate({ "description": "Unix seconds; monotonic per channel.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "stale": Schema.Boolean.annotate({ "description": "Last verified manifest older than 45 days." }), "version": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "UpdateManifestInfo" })
export type WebTransportInfo = { readonly "allow_pooling": boolean, readonly "browser_cert_der"?: string, readonly "browser_sig"?: string, readonly "cert_hash_sha256": string, readonly "cert_hash_sig"?: string | null, readonly "expires_at": number, readonly "host_cert_der"?: string | null, readonly "mldsa_cert_der"?: string, readonly "mldsa_sig"?: string, readonly "port": number, readonly "rollover_sig"?: string } & { readonly [x: string]: Schema.Json }
export const WebTransportInfo = Schema.StructWithRest(Schema.Struct({ "allow_pooling": Schema.Boolean.annotate({ "description": "`allowPooling: true` is a `TypeError` when combined with `serverCertificateHashes`, so a\nclient must pass this. Stated here because a browser that ignores it fails at Web PKI\nvalidation with no useful error." }), "browser_cert_der": Schema.optionalKey(Schema.String.annotate({ "description": "The browser key's certificate — the key that verifies `browser_sig`." })), "browser_sig": Schema.optionalKey(Schema.String.annotate({ "description": "The ECDSA-P384-SHA384 signature (ASN.1 DER) by the host's browser key. This field and the\nfour after it are always sent; a host before 0.49 sends none of them." })), "cert_hash_sha256": Schema.String.annotate({ "description": "Lowercase hex SHA-256 of the leaf certificate DER — the bytes that go in\n`serverCertificateHashes[0].value`. The certificate is ECDSA P-384." }), "cert_hash_sig": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The ECDSA-P256-SHA256 signature (ASN.1 DER) by the host's P-256 identity. A browser that\npins that identity MUST check this; one that has not paired cannot, and does not." })), "expires_at": Schema.Number.annotate({ "description": "Unix seconds. Past this the certificate has rotated and the hash above is stale; fetch\nagain rather than cache. Always under two weeks out — the spec refuses anything longer.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "host_cert_der": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The P-256 identity's certificate — the key that verifies `cert_hash_sig`." })), "mldsa_cert_der": Schema.optionalKey(Schema.String.annotate({ "description": "The ML-DSA-87 identity's certificate — the key that verifies `mldsa_sig`." })), "mldsa_sig": Schema.optionalKey(Schema.String.annotate({ "description": "The ML-DSA-87 signature by the host's ML-DSA-87 identity." })), "port": Schema.Number.annotate({ "description": "UDP port the plane listens on. Not the management port, and not the native plane's.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "rollover_sig": Schema.optionalKey(Schema.String.annotate({ "description": "The P-256 identity's ECDSA-P256-SHA256 signature (ASN.1 DER) over\n`\"punktfunk-wt-pin-v1:\"` + the lowercase hex SHA-256 of `browser_cert_der` + that of\n`mldsa_cert_der`. A browser that pins the P-256 identity moves its pin to those two keys\non it." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Everything `new WebTransport(url, { serverCertificateHashes })` needs.", "identifier": "WebTransportInfo" })
export type ActionList = { readonly "actions": ReadonlyArray<ActionInfo> } & { readonly [x: string]: Schema.Json }
export const ActionList = Schema.StructWithRest(Schema.Struct({ "actions": Schema.Array(ActionInfo) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ActionList" })
export type TokenRequest = { readonly "device_key": string, readonly "next_key"?: NextKey | null, readonly "nonce": string, readonly "signature": string } & { readonly [x: string]: Schema.Json }
export const TokenRequest = Schema.StructWithRest(Schema.Struct({ "device_key": Schema.String.annotate({ "description": "Base64 SPKI of the device's public key: P-256, P-384 or ML-DSA-87. The key it paired\nwith, or the one it moved to with `next_key`." }), "next_key": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<NextKey> => NextKey).annotate({ "description": "A P-384 or ML-DSA-87 key to move this device to. Its first exchange makes it the\ndevice's key, and the key it replaces proves nothing from then on." }), Schema.Null], { mode: "oneOf" })), "nonce": Schema.String.annotate({ "description": "The nonce from `challenge`." }), "signature": Schema.String.annotate({ "description": "Base64 signature over the same message the control stream uses: context, the host's\nidentity fingerprint, then the nonce. ECDSA is ASN.1 DER, P-256 with SHA-256 and P-384\nwith SHA-384. ML-DSA-87 has an empty context." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`POST /auth/device/token` — what a paired browser presents.", "identifier": "TokenRequest" })
export type HostCheck = { readonly "id": string, readonly "impact": string, readonly "impact_id"?: string | null, readonly "params": { readonly [x: string]: string }, readonly "remedy"?: Remedy | null, readonly "remedy_id"?: string | null, readonly "severity": Severity, readonly "since_unix"?: number | null, readonly "source": CheckSource, readonly "status": CheckStatus, readonly "summary": string, readonly "summary_id"?: string | null } & { readonly [x: string]: Schema.Json }
export const HostCheck = Schema.StructWithRest(Schema.Struct({ "id": Schema.String.annotate({ "description": "Console i18n key. See [`ids`]." }), "impact": Schema.String.annotate({ "description": "What breaks. Empty only on `ok`/`inapplicable`." }), "impact_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The host message `impact` is the English of." })), "params": Schema.Record(Schema.String, Schema.String).annotate({ "description": "Interpolation for localized strings (`{user}`, `{group}`). Only the host can see these." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), "remedy": Schema.optionalKey(Schema.Union([Remedy, Schema.Null], { mode: "oneOf" })), "remedy_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The host message the remedy's `text` is the English of." })), "severity": Schema.suspend((): Schema.Codec<Severity> => Severity).annotate({ "description": "Meaningless on `ok`/`inapplicable`; carried so the wire shape never changes as status flips." }), "since_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "First non-ok observation this run. Per-run stamp, not a history." })), "source": CheckSource, "status": CheckStatus, "summary": Schema.String.annotate({ "description": "English fallback. Console localizes when it knows `id`." }), "summary_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The host message `summary` is the English of, worded with `params`." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One health verdict — the wire shape.", "identifier": "HostCheck" })
export type ClientOverlay = { readonly "capture_monitor"?: string | null, readonly "game_session"?: GameSession | null, readonly "identity"?: Identity | null, readonly "joins_desk"?: boolean | null, readonly "keep_alive"?: KeepAlive | null, readonly "max_mode"?: string | null, readonly "mode_conflict"?: ModeConflict | null, readonly "scale"?: number | null, readonly "screen"?: DisplayTarget | null, readonly "set_by"?: SetBy | null, readonly "topology"?: Topology | null } & { readonly [x: string]: Schema.Json }
export const ClientOverlay = Schema.StructWithRest(Schema.Struct({ "capture_monitor": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Deprecated: `screen`'s connector, kept one release for older consoles and SDKs." })), "game_session": Schema.optionalKey(Schema.Union([GameSession, Schema.Null], { mode: "oneOf" })), "identity": Schema.optionalKey(Schema.Union([Identity, Schema.Null], { mode: "oneOf" })), "joins_desk": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "This device joins the desk: with no stream to join and no screen named for it, it streams\nthe host's monitor that is on, and it joins a stream of a monitor on that monitor. An\ninvite that shares the host's screen sets it." })), "keep_alive": Schema.optionalKey(Schema.Union([KeepAlive, Schema.Null], { mode: "oneOf" })), "max_mode": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Largest mode this device is granted, `WIDTHxHEIGHT@HZ`. A phone asking for 4K120\non a weak host degrades every other session; the operator caps it once and the\nclient is told the smaller mode rather than silently given one." })), "mode_conflict": Schema.optionalKey(Schema.Union([ModeConflict, Schema.Null], { mode: "oneOf" })), "scale": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "double" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), Schema.Null]).annotate({ "description": "Scale this device's first screen starts at, on Mutter and niri. A further screen gets\nnone. On Mutter a scale set in the desktop for that screen wins over this one: Mutter\nmints a fresh EDID serial per session, so the host remembers that scale where Mutter's\n`monitors.xml` can't. On niri this one wins over a scale from niri's config. Other\ndesktops do not read it." })), "screen": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<DisplayTarget> => DisplayTarget).annotate({ "description": "What this device streams. `own` opts it out of a host-wide monitor; absent follows\nthe host. The device may write this field and `topology` on its own row." }), Schema.Null], { mode: "oneOf" })), "set_by": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<SetBy> => SetBy).annotate({ "description": "Who last wrote `screen` or `topology`. Absent when neither is set." }), Schema.Null], { mode: "oneOf" })), "topology": Schema.optionalKey(Schema.Union([Topology, Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One paired device's deviations from the host policy\n(`design/web-console-overhaul.md` §6.1).\n\nEvery field is optional and absent means **follow the host**. That is the\nwhole point: a copied policy would silently stop following host changes,\nwhile an overlay only pins what the operator actually chose for this\ndevice. The TV wants take-over and keep-forever; the tablet wants its own\nscreen and no linger — one host policy cannot serve both.\n\n`max_displays` and `layout` are deliberately absent: they are properties of\nthe host's desktop, not of a device connecting to it.", "identifier": "ClientOverlay" })
export type Layout = { readonly "mode"?: LayoutMode, readonly "positions"?: { readonly [x: string]: Position } } & { readonly [x: string]: Schema.Json }
export const Layout = Schema.StructWithRest(Schema.Struct({ "mode": Schema.optionalKey(LayoutMode), "positions": Schema.optionalKey(Schema.Record(Schema.String, Position).annotate({ "description": "Canonical decimal identity-slot ids (`\"1\"`..`\"15\"`) — the exact\nstring `arrange` looks up. [`DisplayPolicy::sanitized`] maps `\"01\"`\n→ `\"1\"` and drops non-ids; a key that never matches is a pin the\nconsole still shows while every session auto-rows past it." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "Layout" })
export type DisplayLayoutRequest = { readonly "positions"?: { readonly [x: string]: Position } } & { readonly [x: string]: Schema.Json }
export const DisplayLayoutRequest = Schema.StructWithRest(Schema.Struct({ "positions": Schema.optionalKey(Schema.Record(Schema.String, Position).annotate({ "description": "`{\"<identity_slot>\": {\"x\": …, \"y\": …}}` desktop top-left per slot." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Manual layout: identity-slot id as string (same id `/display/state` reports) → desktop offset.", "identifier": "DisplayLayoutRequest" })
export type OnWindow = { readonly "focus"?: boolean | null, readonly "fullscreen"?: boolean | null, readonly "move_to_stream_output"?: boolean | null, readonly "workspace"?: WorkspacePlacement | null } & { readonly [x: string]: Schema.Json }
export const OnWindow = Schema.StructWithRest(Schema.Struct({ "focus": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Raise it. Default on: the player launched it, so it is what they want\nin front — a launcher that steals focus back leaves them on the desk." })), "fullscreen": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Make it full-screen. Default off: most games set their own mode, and\nforcing it fights a title that wanted a window." })), "move_to_stream_output": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Move it onto the streamed head if it opened elsewhere. Default on: a\ngame the player cannot see is the whole failure this stage exists for." })), "workspace": Schema.optionalKey(Schema.Union([WorkspacePlacement, Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Per-entry window placement, applied once when the game's own window first\nreaches the screen. Absent keys take the defaults below; `workspace` alone\nfalls back to the host's `launch_workspace` display policy.", "identifier": "OnWindow" })
export type MonitorsResponse = { readonly "compositor"?: string | null, readonly "error"?: string | null, readonly "monitors": ReadonlyArray<ApiMonitorInfo>, readonly "pin_supported": boolean, readonly "pinned"?: string | null } & { readonly [x: string]: Schema.Json }
export const MonitorsResponse = Schema.StructWithRest(Schema.Struct({ "compositor": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Enumeration source (`kwin`, `mutter`, `windows`), when resolved." })), "error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Enumeration failure. `None` with an empty list means the host has no heads." })), "monitors": Schema.Array(ApiMonitorInfo).annotate({ "description": "Heads sorted by `(x, y, connector)`; Windows keeps CCD path priority order." }), "pin_supported": Schema.Boolean.annotate({ "description": "True when this build can stream a chosen physical head: Linux and Windows.\n\nEnumeration and capture are separate, so a host can list heads it cannot stream. The\nconsole treats `false` as a read-only picker." }), "pinned": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Configured pin, even when it matches no head (console can show a dangling pin)." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "MonitorsResponse" })
export type SharedScreen = { readonly "kind": SharedScreenKind, readonly "label"?: string | null } & { readonly [x: string]: Schema.Json }
export const SharedScreen = Schema.StructWithRest(Schema.Struct({ "kind": SharedScreenKind, "label": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`stream`: the name of the device whose stream it joins, `null` if nameless. `monitor`:\nthe monitor's description. `new`: `null`.", "examples": ["Dell U2723QE"] })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What a device invited to share the host's screen gets if it connects now.", "identifier": "SharedScreen" })
export type ScreenRoles = { readonly "host_default": ScreenRole, readonly "offered": ReadonlyArray<ScreenRole>, readonly "yours"?: ScreenRole | null } & { readonly [x: string]: Schema.Json }
export const ScreenRoles = Schema.StructWithRest(Schema.Struct({ "host_default": Schema.suspend((): Schema.Codec<ScreenRole> => ScreenRole).annotate({ "description": "What a connect gets with no pick of the device's: the console's row for it, else the\nhost's topology." }), "offered": Schema.Array(ScreenRole).annotate({ "description": "The roles this host gives. `main` only where the desktop has a main screen." }), "yours": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ScreenRole> => ScreenRole).annotate({ "description": "The role of the calling device's own pick while it counts and its screen is its own.\nNull with no pick, a monitor pick, no `GRANT_DISPLAY`, and on the operator lane." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The roles a device's own screen takes on the desk.", "identifier": "ScreenRoles" })
export type Download = { readonly "app_id": string, readonly "by"?: string | null, readonly "done_bytes": number, readonly "error"?: string | null, readonly "eta_s"?: number, readonly "phase"?: string | null, readonly "rate_bps"?: number, readonly "started_at": string, readonly "state": DownloadState, readonly "title": string, readonly "total_bytes"?: number, readonly "updated_at": string } & { readonly [x: string]: Schema.Json }
export const Download = Schema.StructWithRest(Schema.Struct({ "app_id": Schema.String.annotate({ "description": "Library id, as `GET /library` lists it." }), "by": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Who asked for it: `console`, a client's label. Absent when the plugin started it." })), "done_bytes": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "eta_s": Schema.optionalKey(Schema.Number.annotate({ "description": "Seconds left at the pace over the last [`ETA_WINDOW`], while downloading with a known\ntotal.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "phase": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "rate_bps": Schema.optionalKey(Schema.Number.annotate({ "description": "Bytes per second over the last [`RATE_WINDOW`], while downloading.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "started_at": Schema.String.annotate({ "description": "RFC 3339." }), "state": DownloadState, "title": Schema.String, "total_bytes": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "updated_at": Schema.String.annotate({ "description": "RFC 3339." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One title's download as the host serves it.", "identifier": "Download" })
export type DownloadReport = { readonly "done_bytes"?: number, readonly "error"?: string | null, readonly "external_id": string, readonly "phase"?: string | null, readonly "state": DownloadState, readonly "total_bytes"?: number } & { readonly [x: string]: Schema.Json }
export const DownloadReport = Schema.StructWithRest(Schema.Struct({ "done_bytes": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Why it failed, one sentence for the player." })), "external_id": Schema.String, "phase": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "What the plugin is doing, in its words: `File 2 of 3`, `Verifying`. Cut to\n[`PHASE_MAX`] bytes." })), "state": DownloadState, "total_bytes": Schema.optionalKey(Schema.Number.annotate({ "description": "Absent while the size isn't known yet.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One title in a plugin's report.", "identifier": "DownloadReport" })
export type EmulatorStatus = { readonly "change"?: AccessWalk | null, readonly "detected": ReadonlyArray<EmulatorCopy>, readonly "home": string, readonly "id": string, readonly "install_error"?: string | null, readonly "managed"?: ManagedEmulator | null, readonly "name": string, readonly "offered": boolean, readonly "platforms": ReadonlyArray<string>, readonly "purgeable"?: boolean, readonly "remove_error"?: string | null } & { readonly [x: string]: Schema.Json }
export const EmulatorStatus = Schema.StructWithRest(Schema.Struct({ "change": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AccessWalk> => AccessWalk).annotate({ "description": "The install under way, whether the operator or a plugin's request started it, or the\nremoval under way." }), Schema.Null], { mode: "oneOf" })), "detected": Schema.Array(EmulatorCopy), "home": Schema.String.annotate({ "description": "The folder a plugin is granted to reach the managed copy." }), "id": Schema.String, "install_error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Why the operator's last install did not land, until the next try." })), "managed": Schema.optionalKey(Schema.Union([ManagedEmulator, Schema.Null], { mode: "oneOf" })), "name": Schema.String, "offered": Schema.Boolean.annotate({ "description": "Whether this host's OS has an install channel. A detect-only entry is never offered." }), "platforms": Schema.Array(Schema.String).annotate({ "description": "Platform ids the emulator plays." }), "purgeable": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Whether removing the managed copy can delete its settings and saves too. `false` when they\naren't this account's alone, as with one save folder for every seat on Windows." })), "remove_error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Why the operator's last removal failed, until the next try." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "EmulatorStatus" })
export type FirmwareStatusView = { readonly "any_of": ReadonlyArray<string>, readonly "found": ReadonlyArray<FirmwareFileView>, readonly "note"?: string | null, readonly "ok": boolean, readonly "optional": boolean, readonly "platform": string } & { readonly [x: string]: Schema.Json }
export const FirmwareStatusView = Schema.StructWithRest(Schema.Struct({ "any_of": Schema.Array(Schema.String).annotate({ "description": "Accepted file names." }), "found": Schema.Array(FirmwareFileView), "note": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "What the platform needs, in a phrase a UI shows." })), "ok": Schema.Boolean.annotate({ "description": "The need is met." }), "optional": Schema.Boolean, "platform": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One platform's firmware on the best copy.", "identifier": "FirmwareStatusView" })
export type PreparedCopy = { readonly "exe": string, readonly "steps": ReadonlyArray<PreparedStep> } & { readonly [x: string]: Schema.Json }
export const PreparedCopy = Schema.StructWithRest(Schema.Struct({ "exe": Schema.String.annotate({ "description": "The program, or `flatpak run <app id>`, as the emulator list names it." }), "steps": Schema.Array(PreparedStep) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One copy of the emulator, and what preparing it did.", "identifier": "PreparedCopy" })
export type ExportUnitsRequest = { readonly "dir": string, readonly "game"?: string | null, readonly "platform": string, readonly "units": ReadonlyArray<UnitRef> } & { readonly [x: string]: Schema.Json }
export const ExportUnitsRequest = Schema.StructWithRest(Schema.Struct({ "dir": Schema.String.annotate({ "description": "The folder the files go to: relative to a plugin's own state folder, absolute for the\noperator. Made when missing." }), "game": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "platform": Schema.String, "units": Schema.Array(UnitRef) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ExportUnitsRequest" })
export type ImportUnitsRequest = { readonly "game"?: string | null, readonly "others"?: ReadonlyArray<string>, readonly "platform": string, readonly "units": ReadonlyArray<ImportUnit> } & { readonly [x: string]: Schema.Json }
export const ImportUnitsRequest = Schema.StructWithRest(Schema.Struct({ "game": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "others": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The names a server holds for the same game." })), "platform": Schema.String, "units": Schema.Array(ImportUnit).annotate({ "description": "Rows of one name go to the first of their kinds with a place for it." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ImportUnitsRequest" })
export type DeviceRef = { readonly "fingerprint": string, readonly "name": string, readonly "plane": Plane } & { readonly [x: string]: Schema.Json }
export const DeviceRef = Schema.StructWithRest(Schema.Struct({ "fingerprint": Schema.String, "name": Schema.String.annotate({ "description": "Pairing-store copy, already sanitized." }), "plane": Schema.suspend((): Schema.Codec<Plane> => Plane).annotate({ "description": "The store the device is paired in. Browsers pair into the native store, so `native`." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "DeviceRef" })
export type HookFilter = { readonly "app"?: string | null, readonly "client"?: string | null, readonly "fingerprint"?: string | null, readonly "plane"?: Plane | null, readonly "preset"?: string | null, readonly "profile"?: string | null } & { readonly [x: string]: Schema.Json }
export const HookFilter = Schema.StructWithRest(Schema.Struct({ "app": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Launched app id/title (`stream.*` events)." })), "client": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Client/device name (`session.*`: the Dashboard's short client label)." })), "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Certificate fingerprint (hex, case-insensitive)." })), "plane": Schema.optionalKey(Schema.Union([Plane, Schema.Null], { mode: "oneOf" })), "preset": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The dialled settings preset, by id or name (`client.*`, `session.*`, `stream.*`, `game.*`)." })), "profile": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The profile played as, by id (`client.*`, `session.*`, `stream.*`, `game.*`)." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Exact-match filters on event identity fields. Absent fields do not constrain;\na field set on a kind that does not carry it (e.g. `client` on `host.started`) never matches.", "identifier": "HookFilter" })
export type ClientRef = { readonly "fingerprint"?: string | null, readonly "name": string, readonly "plane": Plane, readonly "preset"?: PresetRef | null, readonly "profile"?: ProfileRef | null } & { readonly [x: string]: Schema.Json }
export const ClientRef = Schema.StructWithRest(Schema.Struct({ "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "name": Schema.String.annotate({ "description": "Display name: the trust-store name (a console rename wins), else the name the client\nsent. On the compat plane it is the name the operator gave the device, since Moonlight\nsends none. Empty when there is no name at all." }), "plane": Plane, "preset": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<PresetRef> => PresetRef).annotate({ "description": "The preset the client dialled with. Absent for plain settings and on GameStream." }), Schema.Null], { mode: "oneOf" })), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileRef> => ProfileRef).annotate({ "description": "The profile the session plays as. On GameStream the owner's." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ClientRef" })
export type SessionRef = { readonly "client": string, readonly "fingerprint"?: string | null, readonly "hdr": boolean, readonly "id": number, readonly "mode": string, readonly "plane": Plane, readonly "preset"?: PresetRef | null, readonly "profile"?: ProfileRef | null } & { readonly [x: string]: Schema.Json }
export const SessionRef = Schema.StructWithRest(Schema.Struct({ "client": Schema.String.annotate({ "description": "Cert-fingerprint prefix, or peer IP for an anonymous client — not [`ClientRef::name`]." }), "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The device's full stable id, for a hook filter. Absent for an anonymous client." })), "hdr": Schema.Boolean, "id": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "mode": Schema.String.annotate({ "description": "`WxH@Hz`, e.g. `\"3840x2160@120\"`." }), "plane": Schema.suspend((): Schema.Codec<Plane> => Plane).annotate({ "description": "Which plane serves it, as `stream.*` and `game.*` also report." }), "preset": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<PresetRef> => PresetRef).annotate({ "description": "See [`ClientRef::preset`]." }), Schema.Null], { mode: "oneOf" })), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileRef> => ProfileRef).annotate({ "description": "See [`ClientRef::profile`]." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Plane-neutral A/V session (distinct from a video [`StreamRef`]).", "identifier": "SessionRef" })
export type StreamRef = { readonly "app"?: string | null, readonly "client": string, readonly "fingerprint"?: string | null, readonly "hdr": boolean, readonly "mode": string, readonly "plane": Plane, readonly "preset"?: PresetRef | null, readonly "profile"?: ProfileRef | null } & { readonly [x: string]: Schema.Json }
export const StreamRef = Schema.StructWithRest(Schema.Struct({ "app": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Store-qualified id on the native plane, app title on GameStream." })), "client": Schema.String, "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The device's stable id — what a hook filter should key on, since a display name is\nneither unique nor fixed. Absent for an anonymous client." })), "hdr": Schema.Boolean, "mode": Schema.String.annotate({ "description": "`WxH@Hz`." }), "plane": Plane, "preset": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<PresetRef> => PresetRef).annotate({ "description": "See [`ClientRef::preset`]." }), Schema.Null], { mode: "oneOf" })), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileRef> => ProfileRef).annotate({ "description": "See [`ClientRef::profile`]." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Live video stream (what the stream marker file reflects).", "identifier": "StreamRef" })
export type GameRefPayload = { readonly "app"?: string | null, readonly "client": string, readonly "fingerprint"?: string | null, readonly "plane": Plane, readonly "preset"?: PresetRef | null, readonly "profile"?: ProfileRef | null, readonly "store"?: string | null, readonly "title": string } & { readonly [x: string]: Schema.Json }
export const GameRefPayload = Schema.StructWithRest(Schema.Struct({ "app": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Store-qualified id (`steam:570`). Absent for an operator-typed GameStream `apps.json` command." })), "client": Schema.String, "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Stable id of the device that launched it; the filter handle a name cannot be." })), "plane": Plane, "preset": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<PresetRef> => PresetRef).annotate({ "description": "The preset of the session that launched it. See [`ClientRef::preset`]." }), Schema.Null], { mode: "oneOf" })), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileRef> => ProfileRef).annotate({ "description": "The profile of the session that launched it. See [`ClientRef::profile`]." }), Schema.Null], { mode: "oneOf" })), "store": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`steam`, `heroic`, `custom`, … when known." })), "title": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "GameRefPayload" })
export type PendingDevice = { readonly "access_level"?: string | null, readonly "age_secs": number, readonly "expires_unix"?: number | null, readonly "fingerprint": string, readonly "granted_unix"?: number | null, readonly "grants"?: number | null, readonly "id": number, readonly "name": string, readonly "origin"?: string | null, readonly "profile"?: ProfileRef | null, readonly "relayed": boolean, readonly "source": string, readonly "unfamiliar_origin": boolean, readonly "until_disconnect": boolean } & { readonly [x: string]: Schema.Json }
export const PendingDevice = Schema.StructWithRest(Schema.Struct({ "access_level": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Stored mask's preset. `null` with no stored record — unlike\n[`NativeClient`], where it is always derivable.", "examples": ["controller"] })), "age_secs": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "expires_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "Stored absolute expiry (unix seconds; often already past). `null` if\nunknown or permanent." })), "fingerprint": Schema.String.annotate({ "description": "Hex SHA-256 of the device certificate — what approval pins." }), "granted_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "Stored grant time, unix seconds. `null` if unknown." })), "grants": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Stored mask if this fingerprint was paired before (expired-guest\nre-knock). `null` if unknown, or a pre-grants record (= full)." })), "id": Schema.Number.annotate({ "description": "Approve/deny id. Per-process; entries expire after ~10 minutes.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "name": Schema.String.annotate({ "description": "Client's own name, else fingerprint-derived.", "examples": ["Enrico's MacBook"] }), "origin": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The page that opened the browser's session. Absent from a client that is not a page.", "examples": ["https://play.example.com"] })), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileRef> => ProfileRef).annotate({ "description": "The profile the device asked to play as. Absent when it named none this host knows." }), Schema.Null], { mode: "oneOf" })), "relayed": Schema.Boolean.annotate({ "description": "The knock came through a page server (the web client). Its `source` is then `\"wan\"`,\nwhatever its address." }), "source": Schema.String.annotate({ "description": "Where the knock came from: `\"lan\"` or `\"wan\"`. A `\"wan\"` device cannot be admitted by\napprove — arm a PIN bound to its fingerprint instead.", "examples": ["lan"] }), "unfamiliar_origin": Schema.Boolean.annotate({ "description": "`origin` is public and no paired device came from it. Its `source` is then `\"wan\"`." }), "until_disconnect": Schema.Boolean.annotate({ "description": "Stored \"this session\" setting if this fingerprint was paired before. `false` if unknown." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Knock awaiting delegated approval (pair here instead of fetching a PIN).", "identifier": "PendingDevice" })
export type SessionSummary = { readonly "audio"?: AudioEgress | null, readonly "bit_depth": number, readonly "bitrate"?: BitrateSpan | null, readonly "bitrate_kbps": number, readonly "bringup_ms": number, readonly "chroma": string, readonly "client": string, readonly "client_name"?: string | null, readonly "codec": string, readonly "duration_s": number, readonly "ended": SessionEndReason, readonly "frames_dropped"?: number, readonly "frames_sent"?: number, readonly "gyro"?: GyroCadence | null, readonly "hdr": boolean, readonly "id": number, readonly "input": InputCounts, readonly "join": boolean, readonly "mode": string, readonly "path_mtu"?: number, readonly "started_unix": number } & { readonly [x: string]: Schema.Json }
export const SessionSummary = Schema.StructWithRest(Schema.Struct({ "audio": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AudioEgress> => AudioEgress).annotate({ "description": "Absent when the session ran no audio plane (synthetic source, or the thread never started)." }), Schema.Null], { mode: "oneOf" })), "bit_depth": Schema.Number.annotate({ "description": "8 or 10. Independent of `hdr` — 10-bit SDR is a mode.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "bitrate": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<BitrateSpan> => BitrateSpan).annotate({ "description": "What the encoder's target did. Absent on a session that opened no encoder." }), Schema.Null], { mode: "oneOf" })), "bitrate_kbps": Schema.Number.annotate({ "description": "The encoder's target when the session ended, kbps. `bitrate` has the span.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "bringup_ms": Schema.Number.annotate({ "description": "Hello → first video packet, ms. `0` if no packet ever left.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "chroma": Schema.String.annotate({ "description": "`4:2:0` or `4:4:4`." }), "client": Schema.String.annotate({ "description": "Cert-fingerprint prefix, or peer IP for an anonymous client." }), "client_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Display name (trust store, else the name the client sent). Absent if nameless." })), "codec": Schema.String.annotate({ "description": "`h264` | `hevc` | `av1` | `pyrowave`." }), "duration_s": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ended": SessionEndReason, "frames_dropped": Schema.optionalKey(Schema.Number.annotate({ "description": "Frames the capturer's encode pool refused. Absent on a capturer that does not\ncount them (everything but the Windows IDD-push and WGC paths), and on GameStream.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "frames_sent": Schema.optionalKey(Schema.Number.annotate({ "description": "Access units the send thread put on the wire. Absent when the video loop\nnever reached its tail — the `host_error` case — and on GameStream.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "gyro": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<GyroCadence> => GyroCadence).annotate({ "description": "Absent when no pad sent motion — most sessions." }), Schema.Null], { mode: "oneOf" })), "hdr": Schema.Boolean, "id": Schema.Number.annotate({ "description": "Same id [`SessionRef`] and the per-session routes carry.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "input": InputCounts, "join": Schema.Boolean.annotate({ "description": "Shared another session's display at ITS mode instead of owning one." }), "mode": Schema.String.annotate({ "description": "`WxH@Hz` as last delivered; a mid-session mode switch moves it." }), "path_mtu": Schema.optionalKey(Schema.Number.annotate({ "description": "Path MTU the QUIC stack settled on, bytes. Absent as `frames_sent` is.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "started_unix": Schema.Number.annotate({ "description": "Host wall clock at stream start, unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Everything the host knows about one finished session.\n\nThe `session.ended` payload, a row of `GET /api/v1/session/last` and the `session.json` of\na diagnostics export.\nA number the host does not accumulate per session is absent rather than zero.", "identifier": "SessionSummary" })
export type LaunchGameResult = { readonly "running"?: boolean, readonly "via": LaunchVia } & { readonly [x: string]: Schema.Json }
export const LaunchGameResult = Schema.StructWithRest(Schema.Struct({ "running": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Present and true when this host already runs it." })), "via": Schema.suspend((): Schema.Codec<LaunchVia> => LaunchVia).annotate({ "description": "`host`: this host starts it. `steam`: the Steam that owns this host's screen was asked to." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "LaunchGameResult" })
export type GpuState = { readonly "active"?: ApiActiveGpu | null, readonly "encoder_pin"?: string | null, readonly "env_override"?: string | null, readonly "gpus": ReadonlyArray<ApiGpu>, readonly "mode": string, readonly "preferred_available": boolean, readonly "preferred_id"?: string | null, readonly "preferred_name"?: string | null, readonly "selected"?: ApiSelectedGpu | null } & { readonly [x: string]: Schema.Json }
export const GpuState = Schema.StructWithRest(Schema.Struct({ "active": Schema.optionalKey(Schema.Union([ApiActiveGpu, Schema.Null], { mode: "oneOf" })), "encoder_pin": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`PUNKTFUNK_ENCODER` when pinned (`qsv` / `nvenc` / …, not `auto`). A pin for another vendor\nthan the session's GPU resolves as `auto`; the console uses this to flag a stale pin." })), "env_override": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`PUNKTFUNK_RENDER_ADAPTER` when set. Windows honours it in `auto`; a manual pick\noverrides it." })), "gpus": Schema.Array(ApiGpu), "mode": Schema.String.annotate({ "description": "`auto` or `manual`." }), "preferred_available": Schema.Boolean, "preferred_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Stored manual pick; retained in `auto` so the console can switch back. May name an absent GPU." })), "preferred_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Label for the stored pick, kept even when that GPU is absent." })), "selected": Schema.optionalKey(Schema.Union([ApiSelectedGpu, Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "GpuState" })
export type StreamInfo = { readonly "bitrate_kbps": number, readonly "codec": ApiCodec, readonly "fps": number, readonly "height": number, readonly "last_resize_ms"?: number | null, readonly "min_fec": number, readonly "packet_size": number, readonly "time_to_first_frame_ms"?: number | null, readonly "width": number } & { readonly [x: string]: Schema.Json }
export const StreamInfo = Schema.StructWithRest(Schema.Struct({ "bitrate_kbps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "codec": ApiCodec, "fps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "height": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "last_resize_ms": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Last mid-stream resize, reconfigure → rebuilt, ms. Native only; `null` if none / GameStream." })), "min_fec": Schema.Number.annotate({ "description": "Client's parity floor per FEC block (`minRequiredFecPackets`).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "packet_size": Schema.Number.annotate({ "description": "Video payload size per packet (bytes).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "time_to_first_frame_ms": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Hello → first video packet, ms. Native only; `null` on GameStream or while still bringing up." })), "width": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Negotiated stream parameters (RTSP on GameStream; live mode on native).", "identifier": "StreamInfo" })
export type HostInfo = { readonly "abi_version": number, readonly "app_version": string, readonly "codecs": ReadonlyArray<ApiCodec>, readonly "door": boolean, readonly "door_off_unfinished"?: boolean, readonly "door_switch_failed"?: boolean, readonly "door_unavailable"?: string | null, readonly "door_unavailable_code"?: string | null, readonly "door_unavailable_params"?: { readonly [x: string]: string } | null, readonly "elevated_commands"?: boolean | null, readonly "encoder"?: string, readonly "fingerprint"?: string | null, readonly "gamestream": boolean, readonly "gfe_version": string, readonly "gpu"?: string, readonly "hostname": string, readonly "local_ip": string, readonly "local_play": boolean, readonly "os": string, readonly "os_name": string, readonly "ports": PortMap, readonly "pq_fingerprint"?: string | null, readonly "uniqueid": string, readonly "version": string } & { readonly [x: string]: Schema.Json }
export const HostInfo = Schema.StructWithRest(Schema.Struct({ "abi_version": Schema.Number.annotate({ "description": "`punktfunk-core` C ABI version.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "app_version": Schema.String.annotate({ "description": "GameStream host version advertised to Moonlight clients." }), "codecs": Schema.Array(ApiCodec).annotate({ "description": "Codecs this host can encode (`Resolved::wire_caps`, not the compile-time list). Empty\non a door." }), "door": Schema.Boolean.annotate({ "description": "This host is the door (Linux, **Reachable without logging in**): a system service that\nplaces every connect on a seat and streams nothing itself." }), "door_off_unfinished": Schema.optionalKey(Schema.Boolean.annotate({ "description": "An off didn't hand everything back, and this is the owner's own host: the door counts as\non until an off here finishes it. Admin lane only." })), "door_switch_failed": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The switch this host last started ran and failed, so the console stops waiting for it.\nAdmin lane only." })), "door_unavailable": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Why turning the door on would be refused here, as the operator's next move, such as the\nfiles a channel installs it with missing, or the account not in `punktfunk-update`. `null`\nwhen it would start, on the door itself and on a seat host, and for every lane but the\nadmin one. The answer is up to 30 s old; a switch request drops it." })), "door_unavailable_code": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The id of `door_unavailable`: the host message `apierr_<code>`." })), "door_unavailable_params": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, Schema.String).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), Schema.Null]).annotate({ "description": "The values of that message's placeholders, by name." })), "elevated_commands": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Whether hooks and prep steps marked `elevated` run as administrator: `true` once an\nadministrator ran `punktfunk-host hooks elevated on` here. `null` where commands can't\nelevate (every OS but Windows), and for every lane but the admin one." })), "encoder": Schema.optionalKey(Schema.String.annotate({ "description": "The encoder of the running session, else of the last one since the host started, such as\n`nvenc`, `vaapi-native` or `software`. Absent before the first." })), "fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Hex SHA-256 of this host's P-256 certificate, the name its clients save it under.\nCarried here so a connect link can name the host. `null` only if the identity could not\nbe parsed.", "examples": ["9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"] })), "gamestream": Schema.Boolean.annotate({ "description": "GameStream/Moonlight-compat planes are running (`--gamestream`). `false` is the default (native only)." }), "gfe_version": Schema.String.annotate({ "description": "GFE version advertised to Moonlight clients." }), "gpu": Schema.optionalKey(Schema.String.annotate({ "description": "Name of the GPU: the one a running session encodes on, else the one the next opens on.\nAbsent on a door and on a box with none." })), "hostname": Schema.String, "local_ip": Schema.String.annotate({ "description": "Fresh LAN IP each request — do not cache. Cold-boot and network-move report\n`127.0.0.1` until a real address exists." }), "local_play": Schema.Boolean.annotate({ "description": "This host starts games on a screen of its own for a client on the same device\n(`POST /game/launch`). A door says so too: the owner's host takes that launch, and names\nits own reason when it has no screen. `false` on a seat." }), "os": Schema.String.annotate({ "description": "OS chain, generic → specific, slash-separated (`windows` | `macos` |\n`linux[/<family>][/<id>]`). Walk most-specific-first; an unknown distro still matches its family.", "examples": ["linux/fedora/bazzite"] }), "os_name": Schema.String.annotate({ "description": "Human-readable OS name: os-release `PRETTY_NAME`, `\"Windows\"`, or macOS with its version\nand build (`\"macOS 27.0.1 (27A123)\"`).", "examples": ["Bazzite 42 (Kinoite)"] }), "ports": PortMap, "pq_fingerprint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Hex SHA-256 of this host's ML-DSA-87 certificate, which an app holds the host to on every\nconnection. Public by construction: every client reads it off the handshake. A connect\nlink carries it, so a first connect over an untrusted path is verified rather than blind.\n`null` only if the identity could not be parsed.", "examples": ["2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae"] })), "uniqueid": Schema.String.annotate({ "description": "Persisted host id; pairing matches on this." }), "version": Schema.String.annotate({ "description": "`punktfunk-host` crate version." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Host identity and capabilities.", "identifier": "HostInfo" })
export type SettingState = { readonly "advanced": boolean, readonly "apply": SettingApply, readonly "default": Schema.Json, readonly "docs": string, readonly "env": string, readonly "group": SettingGroup, readonly "id": string, readonly "kind": SettingKind, readonly "max"?: number | null, readonly "max_len"?: number | null, readonly "min"?: number | null, readonly "options"?: ReadonlyArray<string> | null, readonly "origin"?: string | null, readonly "restart_pending": boolean, readonly "source": SettingSource, readonly "stored"?: Schema.Json, readonly "title": string, readonly "unit"?: string | null, readonly "value": Schema.Json } & { readonly [x: string]: Schema.Json }
export const SettingState = Schema.StructWithRest(Schema.Struct({ "advanced": Schema.Boolean, "apply": SettingApply, "default": Schema.Json.annotate({ "expected": "JSON value" }), "docs": Schema.String.annotate({ "description": "docs-site page slug under `/docs/`." }), "env": Schema.String.annotate({ "description": "The name to set in `host.env` to pin this setting." }), "group": SettingGroup, "id": Schema.String.annotate({ "description": "Store key; the console's copy key is `setting_<id>`." }), "kind": SettingKind, "max": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "double" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), Schema.Null]).annotate({ "description": "`int` and `decimal` only." })), "max_len": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "`text` only." })), "min": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "double" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), Schema.Null]).annotate({ "description": "`int` and `decimal` only." })), "options": Schema.optionalKey(Schema.Union([Schema.Array(Schema.String), Schema.Null]).annotate({ "description": "`enum` only, canonical spellings in display order." })), "origin": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The env var or CLI flag that set `value` (`source` `env` or `flag`)." })), "restart_pending": Schema.Boolean.annotate({ "description": "Changed since the host started, and applies only after a restart." }), "source": SettingSource, "stored": Schema.optionalKey(Schema.Json.annotate({ "expected": "JSON value", "description": "The console's value, even while an env var or flag overrides it." })), "title": Schema.String.annotate({ "description": "English label, for a setting the console has no copy for." }), "unit": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`int` and `decimal` only, e.g. `fps`." })), "value": Schema.Json.annotate({ "expected": "JSON value", "description": "The value in force." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One setting as the console renders it.", "identifier": "SettingState" })
export type InviteKnock = { readonly "code": string, readonly "first_unix": number, readonly "grants": number, readonly "id": string, readonly "name": string, readonly "platform": string, readonly "shares_screen": boolean, readonly "state": KnockState } & { readonly [x: string]: Schema.Json }
export const InviteKnock = Schema.StructWithRest(Schema.Struct({ "code": Schema.String.annotate({ "description": "The code the device shows its user. Approve only after your friend reads out the same.", "examples": ["4F2A 91C3 07BE D512"] }), "first_unix": Schema.Number.annotate({ "description": "When it first knocked, in host unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "grants": Schema.Number.annotate({ "description": "The `GRANT_*` mask it has once you approve: the invite's, or its own when it was paired by\nhand.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "id": Schema.String.annotate({ "description": "The host's name for this request. It stays while the device keeps knocking.", "examples": ["9b2c4d5e6f708192a3b4c5d6e7f80910"] }), "name": Schema.String, "platform": Schema.String.annotate({ "examples": ["ios"] }), "shares_screen": Schema.Boolean.annotate({ "description": "Whether it then shares your screen, by the same rule." }), "state": KnockState }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A device that asks to be let in through an invite. Its name and platform are its own claims.", "identifier": "InviteKnock" })
export type Install = { readonly "free_bytes"?: number, readonly "size_bytes"?: number, readonly "state": InstallState, readonly "target"?: string | null } & { readonly [x: string]: Schema.Json }
export const Install = Schema.StructWithRest(Schema.Struct({ "free_bytes": Schema.optionalKey(Schema.Number.annotate({ "description": "Free space under `target`, filled in by the host when it serves the entry.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "size_bytes": Schema.optionalKey(Schema.Number.annotate({ "description": "Download size while `missing`, size on disk once `installed`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "state": InstallState, "target": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The folder the files go into. Must lie under one of the plugin's write grants; the\noperator's lane only." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Whether a title's files are on this host, as the plugin that lists it reports.", "identifier": "Install" })
export type LaunchSpec = { readonly "args"?: ReadonlyArray<LaunchArg> | null, readonly "kind": string, readonly "value": string } & { readonly [x: string]: Schema.Json }
export const LaunchSpec = Schema.StructWithRest(Schema.Struct({ "args": Schema.optionalKey(Schema.Union([Schema.Array(LaunchArg), Schema.Null]).annotate({ "description": "Values for an `exec` template's parameters, or an `emulator` entry's `platform`, `file`\nand `core`. Each is checked against its character class, and a path must sit inside the\npaths the publishing plugin's manifest names.\nA list rather than a map: a map of strings generates as an untyped object in the SDK." })), "kind": Schema.String.annotate({ "description": "The launch kind (`\"steam_appid\"`, `\"command\"`, `\"exec\"`, …); `launch.rs` resolves each.", "examples": ["steam_appid"] }), "value": Schema.String.annotate({ "description": "Appid for `steam_appid`, the shell command for `command`, or — for `exec` — the name of a\ntemplate in the publishing plugin's manifest." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "How the host launches a title. Open-ended so new stores slot in: the host builds each\nkind's command (`steam_appid` → `steam://rungameid/<value>`); `command` runs `<value>`\nthrough `sh -c` or `cmd.exe /c`.", "identifier": "LaunchSpec" })
export type OwnTitle = { readonly "age_ratings"?: ReadonlyArray<string>, readonly "description"?: string | null, readonly "developer"?: string | null, readonly "genres"?: ReadonlyArray<string>, readonly "platform"?: string | null, readonly "players"?: number | null, readonly "publisher"?: string | null, readonly "region"?: string | null, readonly "release_year"?: number | null, readonly "tags"?: ReadonlyArray<string>, readonly "art"?: Artwork, readonly "id": string, readonly "ids"?: { readonly [x: string]: string }, readonly "role"?: GameRole, readonly "start"?: string | null, readonly "title": string } & { readonly [x: string]: Schema.Json }
export const OwnTitle = Schema.StructWithRest(Schema.Struct({ "age_ratings": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "What age boards gave the title: `PEGI 3`, `7`, `12`, `16`, `18`; `ESRB E`, `E10+`, `T`,\n`M`, `AO`; `USK 0`, `6`, `12`, `16`, `18`. Any other name is dropped. A profile's age\nlimit goes by them.", "examples": [["PEGI 12", "ESRB T"]] })), "description": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "developer": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "genres": Schema.optionalKey(Schema.Array(Schema.String)), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`\"PS2\"`, `\"Xbox 360\"`, `\"SNES\"`, … Installed-store scanners stamp `\"PC\"`;\n`GET /library?platform=` filters on it (case-insensitive).", "examples": ["PS2"] })), "players": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "publisher": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "region": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "release_year": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Year of first release — the granularity metadata sources agree on.", "examples": [2001] })), "tags": Schema.optionalKey(Schema.Array(Schema.String)), "art": Schema.optionalKey(Schema.suspend((): Schema.Codec<Artwork> => Artwork).annotate({ "description": "An `http(s)` URL, or for a cover on the seat's disk the seat's own art path: the box asks\nthe seat's host for that one." })), "id": Schema.String.annotate({ "description": "`own:` and 12 lowercase hex, minted by the seat host.", "examples": ["own:3f9a0c1b2d4e"] }), "ids": Schema.optionalKey(Schema.Record(Schema.String, Schema.String).annotate({ "description": "Its ids in the stores (`steam`, `gog`, `epic`), by which an Art & Metadata source on the box\nfinds the game." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "role": Schema.optionalKey(GameRole), "start": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "A hash of the plugin that found the title and how it starts. The box leaves the title out\nbeside one of its own with the same hash. Absent for a title added by hand." })), "title": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One of a profile's own titles as its seat host publishes it to the box: what a shelf shows,\nnever what starts it. A field added to [`CustomEntry`] stays on the seat until it is added\nhere; one added to [`GameMeta`] leaves it.", "identifier": "OwnTitle" })
export type EntryStats = { readonly "last_played_unix_ms": number, readonly "last_run_ms": number, readonly "launch_count": number, readonly "play_time_ms": number, readonly "mine"?: GameStats | null } & { readonly [x: string]: Schema.Json }
export const EntryStats = Schema.StructWithRest(Schema.Struct({ "last_played_unix_ms": Schema.Number.annotate({ "description": "Unix ms of the most recent launch. Stamped at launch, so a game just started sorts first.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "last_run_ms": Schema.Number.annotate({ "description": "The run that started at `last_played_unix_ms`. Still growing while it runs.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "launch_count": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "play_time_ms": Schema.Number.annotate({ "description": "Every run added up.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "mine": Schema.optionalKey(Schema.Union([GameStats, Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One title on `GET /library`: the host-wide numbers, plus `mine` for the profile the\nrequest named (`?as=`) once that profile has launched the title.", "identifier": "EntryStats" })
export type SourceAccounts = { readonly "accounts": ReadonlyArray<LauncherAccount>, readonly "chosen": ReadonlyArray<string>, readonly "label": string, readonly "source": string } & { readonly [x: string]: Schema.Json }
export const SourceAccounts = Schema.StructWithRest(Schema.Struct({ "accounts": Schema.Array(LauncherAccount), "chosen": Schema.Array(Schema.String).annotate({ "description": "The chosen account ids. Empty: every account's titles show." }), "label": Schema.String, "source": Schema.String.annotate({ "description": "The plugin that reported them.", "examples": ["steam"] }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One source's accounts and the ones the profile in view plays as.", "identifier": "SourceAccounts" })
export type ProviderAccountsInput = { readonly "accounts": ReadonlyArray<LauncherAccount> } & { readonly [x: string]: Schema.Json }
export const ProviderAccountsInput = Schema.StructWithRest(Schema.Struct({ "accounts": Schema.Array(LauncherAccount).annotate({ "description": "Every account the launcher knows on this host. At most 32; a row with a bad or repeated id\nis dropped." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ProviderAccountsInput" })
export type AudioPolicy = { readonly "sessions"?: AudioSessions } & { readonly [x: string]: Schema.Json }
export const AudioPolicy = Schema.StructWithRest(Schema.Struct({ "sessions": Schema.optionalKey(AudioSessions) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Audio while this title runs: which of the sessions on its display hear it.\n`all` is the same as no policy and is stored as none.", "identifier": "AudioPolicy" })
export type DetectHint = { readonly "env_marker"?: EnvMarker | null, readonly "exe"?: string | null, readonly "install_dir"?: string | null, readonly "process_name"?: string | null, readonly "steam_appid"?: number | null } & { readonly [x: string]: Schema.Json }
export const DetectHint = Schema.StructWithRest(Schema.Struct({ "env_marker": Schema.optionalKey(Schema.Union([EnvMarker, Schema.Null], { mode: "oneOf" })), "exe": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "install_dir": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "process_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Weakest signal — see [`DetectSpec::process_name`]." })), "steam_appid": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Without this a Steam plugin degrades from reaper match to install-dir prefix." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Inbound wire half of [`DetectSpec`]: what an operator or plugin can name about\nrecognizing a title. Every field optional; all empty is no hint.\n\nNot returned by the catalog API — detect data does not go outbound.", "identifier": "DetectHint" })
export type MetadataSourceInfo = { readonly "enabled": boolean, readonly "entries": number, readonly "id": string, readonly "matching": Matching, readonly "replace": boolean } & { readonly [x: string]: Schema.Json }
export const MetadataSourceInfo = Schema.StructWithRest(Schema.Struct({ "enabled": Schema.Boolean, "entries": Schema.Number.annotate({ "description": "Entries the source has something for." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "id": Schema.String.annotate({ "description": "The source's plugin id.", "examples": ["steamgriddb"] }), "matching": Matching, "replace": Schema.Boolean.annotate({ "description": "\"Use for every game\": this source's art beats the entry's own. Art only." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One Art & Metadata source as the console lists it, in the operator's order.", "identifier": "MetadataSourceInfo" })
export type MetadataEntryInput = { readonly "art"?: Artwork, readonly "id": string, readonly "meta"?: GameMeta } & { readonly [x: string]: Schema.Json }
export const MetadataEntryInput = Schema.StructWithRest(Schema.Struct({ "art": Schema.optionalKey(Schema.suspend((): Schema.Codec<Artwork> => Artwork).annotate({ "description": "`http(s)` URLs only; the host fetches and keeps them like a provider's CDN art." })), "id": Schema.String.annotate({ "description": "Library id, as `GET /library` lists it (`steam:570`, `custom:3f9a0c1b2d4e`)." }), "meta": Schema.optionalKey(GameMeta) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One entry in a source's push.", "identifier": "MetadataEntryInput" })
export type OverridesAnswer = { readonly "games"?: { readonly [x: string]: OverrideEntry }, readonly "sets"?: { readonly [x: string]: GameOverrides }, readonly "sources"?: { readonly [x: string]: OverrideEntry }, readonly "version"?: number, readonly "box_games"?: { readonly [x: string]: OverrideEntry } | null, readonly "box_sets"?: { readonly [x: string]: GameOverrides } | null, readonly "box_sources"?: { readonly [x: string]: OverrideEntry } | null } & { readonly [x: string]: Schema.Json }
export const OverridesAnswer = Schema.StructWithRest(Schema.Struct({ "games": Schema.optionalKey(Schema.Record(Schema.String, OverrideEntry).annotate({ "description": "Library id (`steam:570`) → its entry." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "sets": Schema.optionalKey(Schema.Record(Schema.String, GameOverrides).annotate({ "description": "Shared overrides by id, 12 lowercase hex." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "sources": Schema.optionalKey(Schema.Record(Schema.String, OverrideEntry).annotate({ "description": "Source (`lutris`) → the entry each of its titles takes when it has none of its own." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "version": Schema.optionalKey(Schema.Number.annotate({ "examples": [1], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "box_games": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, OverrideEntry).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), Schema.Null]).annotate({ "description": "Beside `box_sets`: the box's entries for the games that profile's library lists, which\napply where it has none of its own." })), "box_sets": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, GameOverrides).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), Schema.Null]).annotate({ "description": "With `as` naming a profile with a layer of its own: the box's shared overrides by id,\nwhich that profile's entries may name with `set`. Read only here." })), "box_sources": Schema.optionalKey(Schema.Union([Schema.Record(Schema.String, OverrideEntry).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), Schema.Null]).annotate({ "description": "Beside `box_sets`: the box's entries for the sources with a title in that library." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The body of `GET /library/overrides`.", "identifier": "OverridesAnswer" })
export type ProviderRunningInput = { readonly "running"?: ReadonlyArray<RunningTitle> } & { readonly [x: string]: Schema.Json }
export const ProviderRunningInput = Schema.StructWithRest(Schema.Struct({ "running": Schema.optionalKey(Schema.Array(RunningTitle).annotate({ "description": "Complete running set, not a delta: anything absent is reported as stopped." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ProviderRunningInput" })
export type ScannerInfo = { readonly "enabled": boolean, readonly "entries"?: number | null, readonly "id": string, readonly "label": string, readonly "off_by"?: Layer | null, readonly "origin": SourceOrigin, readonly "provider"?: string | null } & { readonly [x: string]: Schema.Json }
export const ScannerInfo = Schema.StructWithRest(Schema.Struct({ "enabled": Schema.Boolean, "entries": Schema.optionalKey(Schema.Union([Schema.Number.check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Titles this source currently contributes. `None` on `Builtin` (counting would walk launcher files)." })), "id": Schema.String.annotate({ "description": "Entry `store`, provider id, and store claim. One string, so a disabled\ntoggle survives the store's plugin taking over.", "examples": ["steam"] }), "label": Schema.String.annotate({ "examples": ["Steam"] }), "off_by": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<Layer> => Layer).annotate({ "description": "With a profile in view (`as`), who turned the source off. Only the box turns on what the\nbox turned off." }), Schema.Null], { mode: "oneOf" })), "origin": Schema.suspend((): Schema.Codec<SourceOrigin> => SourceOrigin).annotate({ "description": "Always `plugin` on this host. `Builtin` remains so OpenAPI still names it for N-1 consoles." }), "provider": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Provider id. `None` only for a `Builtin` source an N-1 host still reports." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One game source and its enable state — the console toggle row.", "identifier": "ScannerInfo" })
export type CaptureEpisode = { readonly "consecutive_failures": number, readonly "cooldown_ms": number, readonly "recovered": boolean, readonly "stages": ReadonlyArray<CaptureStage>, readonly "stall_class": string, readonly "took_ms": number } & { readonly [x: string]: Schema.Json }
export const CaptureEpisode = Schema.StructWithRest(Schema.Struct({ "consecutive_failures": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "cooldown_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "recovered": Schema.Boolean, "stages": Schema.Array(CaptureStage).annotate({ "description": "The rungs run, in ladder order." }), "stall_class": Schema.String, "took_ms": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One closed staged-recovery episode.", "identifier": "CaptureEpisode" })
export type LogPage = { readonly "dropped": boolean, readonly "entries": ReadonlyArray<LogEntry>, readonly "next": number } & { readonly [x: string]: Schema.Json }
export const LogPage = Schema.StructWithRest(Schema.Struct({ "dropped": Schema.Boolean.annotate({ "description": "Entries between `after` and the first returned one were already evicted." }), "entries": Schema.Array(LogEntry), "next": Schema.Number.annotate({ "description": "Last returned seq, or the request's `after` when the page is empty.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "LogPage" })
export type PairingStatus = { readonly "pending": ReadonlyArray<PendingCeremony>, readonly "pin_pending": boolean } & { readonly [x: string]: Schema.Json }
export const PairingStatus = Schema.StructWithRest(Schema.Struct({ "pending": Schema.Array(PendingCeremony).annotate({ "description": "Parked ceremonies. Echo this identity in the submit so the PIN addresses the\nceremony the operator saw, not a later arrival." }), "pin_pending": Schema.Boolean }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Pairing-flow status.", "identifier": "PairingStatus" })
export type PluginAccessSnapshot = { readonly "denied": ReadonlyArray<string>, readonly "denied_ports"?: ReadonlyArray<number>, readonly "failed"?: ReadonlyArray<AccessFailure>, readonly "grants": ReadonlyArray<Grant>, readonly "pending": ReadonlyArray<PendingRequest>, readonly "plugin": string, readonly "ports"?: ReadonlyArray<number>, readonly "walks"?: ReadonlyArray<AccessWalk> } & { readonly [x: string]: Schema.Json }
export const PluginAccessSnapshot = Schema.StructWithRest(Schema.Struct({ "denied": Schema.Array(Schema.String), "denied_ports": Schema.optionalKey(Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "Denied ports on this computer." })), "failed": Schema.optionalKey(Schema.Array(AccessFailure).annotate({ "description": "Pending rows whose install failed, each until its next try." })), "grants": Schema.Array(Grant), "pending": Schema.Array(PendingRequest), "plugin": Schema.String, "ports": Schema.optionalKey(Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "Granted ports on this computer. See [`PluginAccess::ports`]." })), "walks": Schema.optionalKey(Schema.Array(AccessWalk).annotate({ "description": "Folders whose access is changing for this plugin right now." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What an API read returns for one plugin: its entry plus its pending rows.", "identifier": "PluginAccessSnapshot" })
export type NetChange = { readonly "op": NetChangeOp, readonly "path": string, readonly "to"?: string | null } & { readonly [x: string]: Schema.Json }
export const NetChange = Schema.StructWithRest(Schema.Struct({ "op": Schema.suspend((): Schema.Codec<NetChangeOp> => NetChangeOp).annotate({ "description": "`mkdir` makes the parents too; `remove` takes a file or a folder with everything in it, and\na missing path is fine; `rename` moves `path` to `to`, replacing a file there." }), "path": Schema.String.annotate({ "description": "Absolute, in the plugin's own spelling." }), "to": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Where `rename` moves `path`. Both ends need a write grant." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "NetChange" })
export type NetStat = { readonly "free_bytes"?: number | null, readonly "kind": NetKind, readonly "mtime_ms": number, readonly "size": number } & { readonly [x: string]: Schema.Json }
export const NetStat = Schema.StructWithRest(Schema.Struct({ "free_bytes": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Bytes the desk user may still write on the share: a folder's, when the share tells." })), "kind": NetKind, "mtime_ms": Schema.Number.annotate({ "description": "Last written, in milliseconds since 1970.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "size": Schema.Number.annotate({ "description": "Bytes; 0 for a folder.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What the listed path is itself.", "identifier": "NetStat" })
export type AccessRequest = { readonly "cores"?: ReadonlyArray<string>, readonly "emulators"?: ReadonlyArray<string>, readonly "paths"?: ReadonlyArray<AccessPathRequest>, readonly "ports"?: ReadonlyArray<number>, readonly "reason"?: string | null, readonly "saves"?: boolean } & { readonly [x: string]: Schema.Json }
export const AccessRequest = Schema.StructWithRest(Schema.Struct({ "cores": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "libretro cores the plugin wants in RetroArch (`snes9x`). Each answers with RetroArch's\ncores folder; `refused:no_retroarch` without one on this host." })), "emulators": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "Catalog ids of emulators the plugin wants installed (`pcsx2`). Each answers with the\nfolder the install lands in; the operator's yes installs it, then grants that folder." })), "paths": Schema.optionalKey(Schema.Array(AccessPathRequest)), "ports": Schema.optionalKey(Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "TCP ports on this computer the plugin wants to connect to, for a server that runs\nbeside the host. Each answers as `127.0.0.1:<port>`, where the plugin connects once the\noperator says yes: a network plugin reaches nothing else on this computer. Refused for\na plugin without `network`, for a port of the host's own, and on Windows." })), "reason": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Why the plugin wants it, in the plugin's words. Optional, sanitized, ≤120 chars." })), "saves": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Ask to read and restore emulator saves. One yes covers every emulator on this host; the\nanswer names the folder the grant lands on." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "AccessRequest" })
export type DecideRequest = { readonly "decision": DecisionInput, readonly "form"?: string | null, readonly "path": string, readonly "write"?: boolean | null } & { readonly [x: string]: Schema.Json }
export const DecideRequest = Schema.StructWithRest(Schema.Struct({ "decision": DecisionInput, "form": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "With `allow` and `write`: the plugin form handing the path over (`config`,\n`game:<entry id>`). Its grant goes once every form that handed it lets go." })), "path": Schema.String.annotate({ "description": "The path as it appears in the request or grant list. A port on this computer is spelled\n`127.0.0.1:<port>`; `allow` grants one with or without a pending request." }), "write": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "With `allow`: grant the path directly, pending request or not, read-write when true.\nA file grants its folder. The same refusals apply as to a request." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "DecideRequest" })
export type PluginSummary = { readonly "category"?: string | null, readonly "id": string, readonly "title": string, readonly "ui"?: PluginUiPublic | null, readonly "version"?: string | null } & { readonly [x: string]: Schema.Json }
export const PluginSummary = Schema.StructWithRest(Schema.Struct({ "category": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "id": Schema.String, "title": Schema.String, "ui": Schema.optionalKey(Schema.Union([PluginUiPublic, Schema.Null], { mode: "oneOf" })), "version": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Listing row. Never carries the secret — the browser reaches the UI only through the console proxy.", "identifier": "PluginSummary" })
export type PluginLogBatch = { readonly "entries": ReadonlyArray<PluginLogLine> } & { readonly [x: string]: Schema.Json }
export const PluginLogBatch = Schema.StructWithRest(Schema.Struct({ "entries": Schema.Array(PluginLogLine) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "PluginLogBatch" })
export type PluginRegistration = { readonly "category"?: string | null, readonly "hold_timeout_ms"?: number | null, readonly "holds"?: ReadonlyArray<string>, readonly "title": string, readonly "ui"?: PluginUi | null, readonly "version"?: string | null } & { readonly [x: string]: Schema.Json }
export const PluginRegistration = Schema.StructWithRest(Schema.Struct({ "category": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Plugin kind, not a UI field. Console hides `library` from the nav (those plugins already have\nGame sources); omit the field to keep a nav page." })), "hold_timeout_ms": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "How long a hold may take, 1–120 000 ms. Absent means 30 000." })), "holds": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "Stages this plugin holds (`game.launching`). The host POSTs the event to `/__hold` on\n`ui.port` and waits for a 2xx. Needs `ui`." })), "title": Schema.String, "ui": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<PluginUi> => PluginUi).annotate({ "description": "Absent `ui` is a live listing with no nav entry — not an error." }), Schema.Null], { mode: "oneOf" })), "version": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "PluginRegistration" })
export type ProfileCreate = { readonly "accent"?: string | null, readonly "display_name": string, readonly "home"?: Home | null, readonly "seat"?: boolean, readonly "seat_account"?: string | null, readonly "seat_password"?: string, readonly "windows_account"?: string | null } & { readonly [x: string]: Schema.Json }
export const ProfileCreate = Schema.StructWithRest(Schema.Struct({ "accent": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`#RRGGBB`." })), "display_name": Schema.String, "home": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<Home> => Home).annotate({ "description": "Defaults to `desktop`." }), Schema.Null], { mode: "oneOf" })), "seat": Schema.optionalKey(Schema.Boolean.annotate({ "description": "A desktop of its own (the default), or the box's own session under another name. A\ndesktop of its own needs seats on Windows and the door on Linux. Ignored when\n[`windows_account`](Self::windows_account) is set." })), "seat_account": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "With `seat`, an account that already exists, which the seat runs on instead of one\npunktfunk makes: a local Windows standard account on Windows Server, a person's own login\non a Linux door." })), "seat_password": Schema.optionalKey(Schema.String.annotate({ "description": "That account's password, entered once. Windows seals it; Linux checks it and keeps\nnothing." })), "windows_account": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Bind this profile to a local Windows account that takes the console in turn\n(`design/windows-take-turns.md`). When set, the profile is a take-turns profile and\n`seat` does not apply." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What a new profile starts as.", "identifier": "ProfileCreate" })
export type ProfileUpdate = { readonly "accent"?: string | null, readonly "display_name"?: string | null, readonly "home"?: Home | null, readonly "seat_password"?: string } & { readonly [x: string]: Schema.Json }
export const ProfileUpdate = Schema.StructWithRest(Schema.Struct({ "accent": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`#RRGGBB`." })), "display_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "home": Schema.optionalKey(Schema.Union([Home, Schema.Null], { mode: "oneOf" })), "seat_password": Schema.optionalKey(Schema.String.annotate({ "description": "The new password of an adopted account, after it changed in Windows." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A change to a profile; absent fields stay.", "identifier": "ProfileUpdate" })
export type InUse = { readonly "by": UsedBy, readonly "last_used_s": number | null, readonly "may_take": boolean } & { readonly [x: string]: Schema.Json }
export const InUse = Schema.StructWithRest(Schema.Struct({ "by": UsedBy, "last_used_s": Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Seconds since the seat's last input. `null` when its host doesn't say.", "examples": [720] }), "may_take": Schema.Boolean.annotate({ "description": "The asking device may ask its person whether to play there instead, and connect with\n`take_over` once they agree. Without that a connect is refused." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Who uses a profile's seat, and whether the asking device may take it over.", "identifier": "InUse" })
export type SeatCheck = { readonly "code": string, readonly "id"?: string | null, readonly "level": CheckLevel, readonly "message": string, readonly "params"?: { readonly [x: string]: string }, readonly "seat_id"?: string | null, readonly "seat_name"?: string | null } & { readonly [x: string]: Schema.Json }
export const SeatCheck = Schema.StructWithRest(Schema.Struct({ "code": Schema.String.annotate({ "description": "A stable id such as `rds_role`.", "examples": ["rds_role"] }), "id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The host message `message` is the English of, worded with `params`." })), "level": CheckLevel, "message": Schema.String.annotate({ "description": "One plain sentence for the operator." }), "params": Schema.optionalKey(Schema.Record(Schema.String, Schema.String).annotate({ "description": "The values of that message's placeholders, by name." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "seat_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The seat it is about; absent when it is about the box." })), "seat_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The name of the profile that plays on that seat, when one does." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One thing the seat checks found.", "identifier": "SeatCheck" })
export type DeskPad = { readonly "bluetooth": boolean, readonly "key": string, readonly "label"?: string | null, readonly "name": string, readonly "present": boolean, readonly "product_id": number, readonly "profile"?: string | null, readonly "state": DeskPadState, readonly "vendor_id": number } & { readonly [x: string]: Schema.Json }
export const DeskPad = Schema.StructWithRest(Schema.Struct({ "bluetooth": Schema.Boolean.annotate({ "description": "Connected over Bluetooth, with no cable or receiver." }), "key": Schema.String.annotate({ "description": "Names the controller in `PUT /profiles/pads/{key}`. Stable across a replug and a restart.", "examples": ["usb-28de-1304-s-FXA99614007BD"] }), "label": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The name the operator gave it, shown in place of `name`.", "examples": ["Couch puck"] })), "name": Schema.String.annotate({ "description": "What the hardware calls itself.", "examples": ["Steam Controller Puck"] }), "present": Schema.Boolean.annotate({ "description": "Plugged in or connected now. A controller a profile holds stays listed while it isn't." }), "product_id": Schema.Number.annotate({ "description": "The USB product id.", "examples": [4868], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "profile": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The profile it is given to." })), "state": DeskPadState, "vendor_id": Schema.Number.annotate({ "description": "The USB vendor id.", "examples": [10462], "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A game controller plugged into this PC or connected over Bluetooth, or one a profile holds.", "identifier": "DeskPad" })
export type SignedInDevice = { readonly "added_unix": number, readonly "fingerprint": string, readonly "kind": SignedInKind, readonly "last_unix": number, readonly "moonlight": boolean, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const SignedInDevice = Schema.StructWithRest(Schema.Struct({ "added_unix": Schema.Number.annotate({ "description": "When it first signed in, unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "fingerprint": Schema.String.annotate({ "description": "SHA-256 of the device's certificate, lowercase hex." }), "kind": SignedInKind, "last_unix": Schema.Number.annotate({ "description": "When it last unlocked or rejoined, unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "moonlight": Schema.Boolean.annotate({ "description": "A Moonlight pairing rather than a Punktfunk one. Never on a person's own account." }), "name": Schema.String.annotate({ "description": "The name it paired with." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A device signed in to a profile on a person's own Linux account, or on a locked profile's\nlist.", "identifier": "SignedInDevice" })
export type ProfileLock = { readonly "failed_pins": number, readonly "locked": boolean, readonly "pin": boolean, readonly "shared_with"?: string | null, readonly "playing": ReadonlyArray<PlayingDevice> } & { readonly [x: string]: Schema.Json }
export const ProfileLock = Schema.StructWithRest(Schema.Struct({ "failed_pins": Schema.Number.annotate({ "description": "Wrong PINs in the last 15 minutes over all devices. At 10, PIN entry waits.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "locked": Schema.Boolean.annotate({ "description": "Only the devices on its list, and a device that brings its PIN, open it. Also `true` for\nevery profile while the lock file doesn't read." }), "pin": Schema.Boolean.annotate({ "description": "It has a PIN." }), "shared_with": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The owner profile whose lock opens it, for a profile that shares the owner's desktop:\nthe other fields are that lock's." })), "playing": Schema.Array(PlayingDevice).annotate({ "description": "The devices playing as it now, on its desktop's other profiles too: the ones a lock would\ncut off unless they are kept." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A profile's lock, as the console shows it.", "identifier": "ProfileLock" })
export type SessionSettings = { readonly "disconnect_grace_seconds"?: number, readonly "game_on_new_launch"?: GameOnNewLaunch, readonly "game_on_session_end"?: GameOnSessionEnd, readonly "session_on_game_exit"?: boolean, readonly "version"?: number } & { readonly [x: string]: Schema.Json }
export const SessionSettings = Schema.StructWithRest(Schema.Struct({ "disconnect_grace_seconds": Schema.optionalKey(Schema.Number.annotate({ "description": "Ignored unless `game_on_session_end` is `Always`.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "game_on_new_launch": Schema.optionalKey(GameOnNewLaunch), "game_on_session_end": Schema.optionalKey(GameOnSessionEnd), "session_on_game_exit": Schema.optionalKey(Schema.Boolean), "version": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionSettings" })
export type LinkMinute = { readonly "abr_backoffs": number, readonly "abr_max_kbps": number, readonly "abr_min_kbps": number, readonly "acked_p": number, readonly "anchor_p": number, readonly "egress_kbps": number, readonly "fec_max_pct": number, readonly "fec_min_pct": number, readonly "gaps": number, readonly "idr": number, readonly "intra_refresh": number, readonly "keyframe_req": number, readonly "link_kbps": number, readonly "loss_head": number, readonly "loss_max_ppm": number, readonly "loss_mean_ppm": number, readonly "loss_mid": number, readonly "loss_tail": number, readonly "loss_windows": number, readonly "resend_pkts": number, readonly "retargets": number, readonly "rfi": number, readonly "rfi_declined": number, readonly "secs": number, readonly "session_id": number, readonly "shape": LinkShape, readonly "sock_drops": number, readonly "unrecovered": number, readonly "windows": number } & { readonly [x: string]: Schema.Json }
export const LinkMinute = Schema.StructWithRest(Schema.Struct({ "abr_backoffs": Schema.Number.annotate({ "description": "Client bitrate asks below the rate the encoder was running. The host cannot see which\nof loss, delay or decode drove them — only that the client's controller retreated.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "abr_max_kbps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "abr_min_kbps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "acked_p": Schema.Number.annotate({ "description": "Frames encoded against one the client confirmed, while the link showed loss.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "anchor_p": Schema.Number.annotate({ "description": "What the encoder answered an RFI with: a clean P against a surviving reference, or a\nwave that recodes the picture over at most a quarter second.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "egress_kbps": Schema.Number.annotate({ "description": "Sealed wire throughput over the window.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "fec_max_pct": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "fec_min_pct": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "gaps": Schema.Number.annotate({ "description": "Pipeline gaps this host announced: its own stalls, not the network's.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "idr": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "intra_refresh": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "keyframe_req": Schema.Number.annotate({ "description": "Client decode-recovery asks, and the IDRs actually forced (the cooldown coalesces).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "link_kbps": Schema.Number.annotate({ "description": "The link rate the client last reported, which the pacer resolves its `L` from.\n`0` = none.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "loss_head": Schema.Number.annotate({ "description": "Shards the client never got, by where in their frame they fell: the first twelve\ndata shards, the middle, and the last twelve with all parity.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "loss_max_ppm": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "loss_mean_ppm": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "loss_mid": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "loss_tail": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "loss_windows": Schema.Number.annotate({ "description": "Of `windows`, those that reported any loss.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "resend_pkts": Schema.Number.annotate({ "description": "Packets resent on a client's NACK.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "retargets": Schema.Number.annotate({ "description": "Times the encoder's rate actually moved.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "rfi": Schema.Number.annotate({ "description": "Client reference-frame invalidation asks, and those the encoder refused (each refusal\ncosts an IDR).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "rfi_declined": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "secs": Schema.Number.annotate({ "description": "Seconds this line covers. 60, except the last line of a session.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "session_id": Schema.Number.annotate({ "description": "The `/status` session id, so a line ties to a row.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "shape": Schema.suspend((): Schema.Codec<LinkShape> => LinkShape).annotate({ "description": "The shape the client asked for." }), "sock_drops": Schema.Number.annotate({ "description": "Packets the client's own receive buffer dropped.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "unrecovered": Schema.Number.annotate({ "description": "Windows that closed with frames parity could not repair.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "windows": Schema.Number.annotate({ "description": "Client loss reports that closed here. 0 = the client sent none, which is itself a fault.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One minute of link health for one session. Every field is a delta for the window except\nthe bands, which are min..max over it.", "identifier": "LinkMinute" })
export type StatsSample = { readonly "bitrate_kbps": number, readonly "fec_recovered"?: number, readonly "fec_us"?: number, readonly "fps": number, readonly "frames_dropped"?: number, readonly "host_p50_us"?: number, readonly "host_p99_us"?: number, readonly "mbps": number, readonly "packets_dropped"?: number, readonly "repeat_fps": number, readonly "rtt_us"?: number, readonly "seal_us"?: number, readonly "send_dropped"?: number, readonly "session_id": number, readonly "sock_us"?: number, readonly "stages": ReadonlyArray<StageTiming>, readonly "t_ms": number } & { readonly [x: string]: Schema.Json }
export const StatsSample = Schema.StructWithRest(Schema.Struct({ "bitrate_kbps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "fec_recovered": Schema.optionalKey(Schema.Number.annotate({ "description": "FEC shards the receiver recovered. Only a client measures it.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "fec_us": Schema.optionalKey(Schema.Number.annotate({ "description": "Sealing one frame, mean µs over the window: FEC parity, AES-GCM, the socket sends.\nNative only; timed while a capture runs.", "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" }))), "fps": Schema.Number.annotate({ "description": "Genuine new frames/s from the source (not including repeats).", "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), "frames_dropped": Schema.optionalKey(Schema.Number.annotate({ "description": "Counters are deltas for this window. `None` = this path cannot see it, never a zero it\ndid not measure. Frames the host dropped: the driver's pool, or GameStream's queue.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "host_p50_us": Schema.optionalKey(Schema.Number.annotate({ "description": "Capture → fully sent, p50/p99 µs: the span a client's `host` term reports.", "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" }))), "host_p99_us": Schema.optionalKey(Schema.Number.annotate({ "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" }))), "mbps": Schema.Number.annotate({ "description": "Attempted sealed wire Mb/s at seal time (AU + shard framing + FEC, including\ndatagram-aligned zero-pad). Not goodput; socket send drops do not reduce it.", "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), "packets_dropped": Schema.optionalKey(Schema.Number.annotate({ "description": "Receiver-side loss. Only a client measures it; recordings older than this field hold 0.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "repeat_fps": Schema.Number.annotate({ "description": "Re-encoded holds/s — source starvation, not new frames.", "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" })), "rtt_us": Schema.optionalKey(Schema.Number.annotate({ "description": "Smoothed QUIC round trip to the client, µs.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "seal_us": Schema.optionalKey(Schema.Number.annotate({ "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" }))), "send_dropped": Schema.optionalKey(Schema.Number.annotate({ "description": "Host send-buffer overflow / EAGAIN.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "session_id": Schema.Number.annotate({ "description": "Distinguishes concurrent sessions (usually constant for one loop).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "sock_us": Schema.optionalKey(Schema.Number.annotate({ "format": "float" }).check(Schema.isFinite().annotate({ "expected": "a finite number" }))), "stages": Schema.Array(StageTiming), "t_ms": Schema.Number.annotate({ "description": "Milliseconds since capture start (monotonic; stamped by [`StatsRecorder::push_sample`]).", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One aggregated sample (~2 s native, ~1 s GameStream).", "identifier": "StatsSample" })
export type ControllerRow = { readonly "access_level": string, readonly "client": string, readonly "client_name"?: string | null, readonly "id": number, readonly "pads": ReadonlyArray<number>, readonly "phase": Phase, readonly "plane": Plane, readonly "preferred_pad_slot"?: number, readonly "profile"?: ProfileRef | null, readonly "seat"?: string | null, readonly "shared_pad_slot"?: number, readonly "uptime_s": number } & { readonly [x: string]: Schema.Json }
export const ControllerRow = Schema.StructWithRest(Schema.Struct({ "access_level": Schema.String.annotate({ "description": "`full` | `controller` | `view` | `custom`, live. A pad session starts as `controller`." }), "client": Schema.String.annotate({ "description": "Fingerprint prefix, or peer IP for an anonymous client." }), "client_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Display name (trust store, else the name the client sent). `null` if nameless." })), "id": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "pads": Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "OS pad slots it holds, lowest first. Slot `n` is player `n + 1` to a local co-op game." }), "phase": Schema.suspend((): Schema.Codec<Phase> => Phase).annotate({ "description": "`streaming` while its controllers are live; `ending` once it is about to go." }), "plane": Plane, "preferred_pad_slot": Schema.optionalKey(Schema.Number.annotate({ "description": "Player slot the operator picked, 0-based. `null` = whichever comes free.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileRef> => ProfileRef).annotate({ "description": "The profile whose desktop gets the controllers. Blank, like `client_name`, for another\ndevice's row on the cert lane." }), Schema.Null], { mode: "oneOf" })), "seat": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "To the operator, for a row of a seat: the profile whose seat host runs it, whose proxy\nreaches it. Absent for a row of the host that answers." })), "shared_pad_slot": Schema.optionalKey(Schema.Number.annotate({ "description": "Player slot its pads share with whoever holds it, 0-based.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "uptime_s": Schema.Number.annotate({ "description": "Seconds since it started.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One pad session: a device whose controllers reach this host's games, with no picture, no\nencoder and no streaming slot. `DELETE /session/{id}`, `PUT /session/{id}/access`,\n`PUT /session/{id}/player` and `GET /session/{id}/pads` take its id as a session's.", "identifier": "ControllerRow" })
export type DisplayHealth = { readonly "driver_protocol"?: number | null, readonly "host_protocol": number, readonly "last_transaction"?: TopologyTransaction | null, readonly "pnp_leases": number, readonly "topology_generation": number } & { readonly [x: string]: Schema.Json }
export const DisplayHealth = Schema.StructWithRest(Schema.Struct({ "driver_protocol": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Protocol the installed pf-vdisplay driver answered at the last handshake; absent until a session ran one." })), "host_protocol": Schema.Number.annotate({ "description": "Protocol this host drives; a driver answering less fails every session.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "last_transaction": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<TopologyTransaction> => TopologyTransaction).annotate({ "description": "The most recent topology transaction, if any." }), Schema.Null], { mode: "oneOf" })), "pnp_leases": Schema.Number.annotate({ "description": "Monitor devnodes disabled for a stream and not yet re-enabled (a leftover here after a\ncrash is what the next host start replays).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "topology_generation": Schema.Number.annotate({ "description": "Count of topology transactions that observed a change since the host started.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Host-wide Windows display health: the topology transaction log and the leases the stream holds.", "identifier": "DisplayHealth" })
export type ActiveGame = { readonly "app_id"?: string | null, readonly "awaiting_window"?: boolean, readonly "client": string, readonly "endable"?: boolean, readonly "grace_remaining_s"?: number | null, readonly "outcome"?: GameOutcome | null, readonly "plane": Plane, readonly "seat"?: string | null, readonly "session_id"?: number, readonly "state": string, readonly "store"?: string | null, readonly "title": string } & { readonly [x: string]: Schema.Json }
export const ActiveGame = Schema.StructWithRest(Schema.Struct({ "app_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Store-qualified library id (`steam:570`); matches `GET /library`. Absent for a typed GameStream command." })), "awaiting_window": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Present and true while `running` on a host that will report `window` next. A launch hold\nwaits for that instead of revealing a game that is still loading. On a `grace` or\n`detached` row: the game was still starting when its session ended." })), "client": Schema.String.annotate({ "description": "Client-supplied device name of the session that launched it; may be empty." }), "endable": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Present and true when this caller may end it with `POST /game/end`: the operator any\nlaunched game, a paired device only a game it launched." })), "grace_remaining_s": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Seconds until this game is ended — only present on a `grace` row." })), "outcome": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<GameOutcome> => GameOutcome).annotate({ "description": "On a `local` row that is `exited` because the launch was refused late or died at the\nstart, for a minute: why, as a host message." }), Schema.Null], { mode: "oneOf" })), "plane": Schema.suspend((): Schema.Codec<Plane> => Plane).annotate({ "description": "`native`, `gamestream`, `web`, or `local`: this host started it on its own screen for a\nclient on the same device, with no stream. A `local` row's `client` is `desk`." }), "seat": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "To the operator, for a row of a seat: the profile whose seat host runs it, whose proxy\nreaches it. Absent for a row of the host that answers." })), "session_id": Schema.optionalKey(Schema.Number.annotate({ "description": "Streaming session; `null` on a `local`, `grace`, `detached` or waiting-launch row. Pass\nit to `DELETE /session/{id}` to stop that one session.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "state": Schema.String.annotate({ "description": "`launching` | `running` | `window` (its window is on the screen) | `exited` |\n`untracked` (exit will never be seen) | `grace` (reconnect window) | `detached` (still\nrunning, no session holds it).", "examples": ["running"] }), "store": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Which store surfaced it (`steam`, `heroic`, `custom`, …), when known." })), "title": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "ActiveGame" })
export type SteamEntryList = { readonly "entries": ReadonlyArray<SteamEntry>, readonly "sources": ReadonlyArray<SteamSource>, readonly "steam_owns_desk": boolean } & { readonly [x: string]: Schema.Json }
export const SteamEntryList = Schema.StructWithRest(Schema.Struct({ "entries": Schema.Array(SteamEntry), "sources": Schema.Array(SteamSource), "steam_owns_desk": Schema.Boolean.annotate({ "description": "Steam owns the box's screen (Game Mode): only what Steam starts is shown there." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The titles a Steam entry may start, and where they come from.", "identifier": "SteamEntryList" })
export type CatalogResponse = { readonly "busy": boolean, readonly "host": HostFacts, readonly "plugins": ReadonlyArray<CatalogEntry>, readonly "sources": ReadonlyArray<SourceView> } & { readonly [x: string]: Schema.Json }
export const CatalogResponse = Schema.StructWithRest(Schema.Struct({ "busy": Schema.Boolean, "host": HostFacts, "plugins": Schema.Array(CatalogEntry), "sources": Schema.Array(SourceView) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "CatalogResponse" })
export type Job = { readonly "entry_id"?: string | null, readonly "error"?: string | null, readonly "finished_at"?: number | null, readonly "id": string, readonly "kind": string, readonly "log": ReadonlyArray<string>, readonly "phase": string, readonly "pkg"?: string | null, readonly "plugin_id"?: string | null, readonly "source"?: string | null, readonly "started"?: boolean | null, readonly "started_at": number, readonly "state": State, readonly "target": string, readonly "walk"?: AccessWalk | null } & { readonly [x: string]: Schema.Json }
export const Job = Schema.StructWithRest(Schema.Struct({ "entry_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The catalog entry of a store install." })), "error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "finished_at": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "id": Schema.String, "kind": Schema.String, "log": Schema.Array(Schema.String), "phase": Schema.String, "pkg": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The npm package. A URL or git install has it once the install names it." })), "plugin_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The id the plugin registers under: its manifest's id once the package is installed, until\nthen the catalog entry's id or one read from the package name." })), "source": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The catalog source of a store install." })), "started": Schema.optionalKey(Schema.Union([Schema.Boolean, Schema.Null]).annotate({ "description": "Whether the plugin registered within 30 s of the runner's restart. Absent when nothing\nwaited: a removal, a failure, a runner that did not come up, or no known plugin id." })), "started_at": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "state": State, "target": Schema.String, "walk": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AccessWalk> => AccessWalk).annotate({ "description": "The oldest folder whose access is changing while the job runs, whoever it is for." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One install or uninstall. Snake_case matches the management API; index/sources/manifest files\nuse npm camelCase.\n\n`phase` is an id clients key on: `queued` (waits for the jobs before it), `verifying`,\n`installing`, `removing`, `checking`, `rolling back`, `recording`, `refreshing credentials`,\n`restarting runner`, `starting runner`, `starting` (installed, waiting up to 30 s for the\nplugin to register) and `done`. A failed job keeps the phase it failed in.", "identifier": "Job" })
export type UpdateStatus = { readonly "apply": string, readonly "available": boolean, readonly "channel": string, readonly "channel_hint": string, readonly "check_disabled": boolean, readonly "current_version": string, readonly "install_kind": string, readonly "job"?: UpdateJobInfo | null, readonly "last_checked_unix"?: number | null, readonly "last_error"?: string | null, readonly "last_result"?: UpdateResultInfo | null, readonly "manifest"?: UpdateManifestInfo | null, readonly "not_published": boolean, readonly "opt_in_hint"?: string | null } & { readonly [x: string]: Schema.Json }
export const UpdateStatus = Schema.StructWithRest(Schema.Struct({ "apply": Schema.String.annotate({ "description": "`notify` (show the command) | `full` (one-click) | `staged` (apply + reboot)." }), "available": Schema.Boolean.annotate({ "description": "Newer than `current_version` on this channel. Unparseable pairs never flag." }), "channel": Schema.String.annotate({ "description": "`stable` | `canary`." }), "channel_hint": Schema.String.annotate({ "description": "Copy-paste update command for this install kind; for `mac-app`, the newer disk image's\ndownload link once a check found one." }), "check_disabled": Schema.Boolean.annotate({ "description": "`PUNKTFUNK_UPDATE_CHECK=0`." }), "current_version": Schema.String, "install_kind": Schema.String.annotate({ "description": "`windows-installer` | `mac-app` | `sysext` | `rpm-ostree` | `apt` | `dnf` | `zypper` |\n`pacman` | `steamos-source` | `nix` | `source`." }), "job": Schema.optionalKey(Schema.Union([UpdateJobInfo, Schema.Null], { mode: "oneOf" })), "last_checked_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Last successful check (unix seconds)." })), "last_error": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Last check failure, verbatim." })), "last_result": Schema.optionalKey(Schema.Union([UpdateResultInfo, Schema.Null], { mode: "oneOf" })), "manifest": Schema.optionalKey(Schema.Union([UpdateManifestInfo, Schema.Null], { mode: "oneOf" })), "not_published": Schema.Boolean.annotate({ "description": "Feed 404 for this channel: nothing published yet, not a check failure.\nMutually exclusive with `last_error`. Never set once a manifest has been\nseen — a feed that then 404s is an error." }), "opt_in_hint": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "One-click apply is possible but not opted in — command to run\n(Linux: join `punktfunk-update`)." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "UpdateStatus" })
export type DiagnosticsReport = { readonly "checks": ReadonlyArray<HostCheck>, readonly "ran_at_unix": number } & { readonly [x: string]: Schema.Json }
export const DiagnosticsReport = Schema.StructWithRest(Schema.Struct({ "checks": Schema.Array(HostCheck).annotate({ "description": "Every registered check, worst-first, including `ok` and `inapplicable`. The console decides\nwhat to hide." }), "ran_at_unix": Schema.Number.annotate({ "description": "Last probe run, unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The `GET /diagnostics` body.", "identifier": "DiagnosticsReport" })
export type EffectivePolicy = { readonly "identity": Identity, readonly "keep_alive": KeepAlive, readonly "layout": Layout, readonly "max_displays": number, readonly "mode_conflict": ModeConflict, readonly "topology": Topology } & { readonly [x: string]: Schema.Json }
export const EffectivePolicy = Schema.StructWithRest(Schema.Struct({ "identity": Identity, "keep_alive": KeepAlive, "layout": Layout, "max_displays": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "mode_conflict": ModeConflict, "topology": Topology }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The six axes after preset expansion. What lifecycle/registry read, and\nwhat mgmt echoes as in-force.\n\nEvery field is required on the wire. This type is also\n[`CustomPresetInput::fields`] (`POST/PUT /display/presets`) and a\nresponse member three times. `#[serde(default)]` would turn\n`{\"name\":\"Kiosk\",\"fields\":{}}` into a 201 storing six unchosen axes and\nmake all six optional in OpenAPI. Catalog tolerance for older entries\nlives on the read path only: [`StoredEffectivePolicy`].", "identifier": "EffectivePolicy" })
export type DisplayPolicy = { readonly "capture_monitor"?: string | null, readonly "clients"?: { readonly [x: string]: ClientOverlay }, readonly "ddc_power_off"?: boolean, readonly "edid_lock"?: boolean, readonly "game_session"?: GameSession, readonly "identity"?: Identity, readonly "keep_alive"?: KeepAlive, readonly "keep_monitors"?: ReadonlyArray<string>, readonly "launch_workspace"?: WorkspacePlacement, readonly "layout"?: Layout, readonly "max_displays"?: number, readonly "mode_conflict"?: ModeConflict, readonly "pnp_disable_monitors"?: boolean, readonly "preset"?: Preset, readonly "screen"?: DisplayTarget | null, readonly "topology"?: Topology, readonly "version"?: number } & { readonly [x: string]: Schema.Json }
export const DisplayPolicy = Schema.StructWithRest(Schema.Struct({ "capture_monitor": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Deprecated: `screen`'s connector, kept one release for older consoles and SDKs. Read\nwhen `screen` is absent; written from `screen`." })), "clients": Schema.optionalKey(Schema.Record(Schema.String, ClientOverlay).annotate({ "description": "Per-device deviations, keyed by pairing fingerprint — what identity\nslots, admission and the device list already key on (never an address:\na dual-boot box keeps its fingerprint and changes its IP).\n\nWritten only through `/display/clients/{fp}`; the host-wide PUT refuses\na non-empty `clients` key, so a stale console cannot round-trip the\nwhole map back over a change it never saw." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "ddc_power_off": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Windows: DDC/CI panel off (VCP 0xD6) before Exclusive isolate, on at\nrestore. Cuts standby auto-input-scan / DP link churn on a dark\nphysical. Best-effort; no DDC/CI → skip. Orthogonal to `preset`; default off." })), "edid_lock": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Windows/AMD: pin connector EDID emulation while streaming\n(`pf_win_display::adl_emul`). Locked at first Exclusive isolate\nbefore physicals deactivate (awake sink answers the live-EDID read),\nunlocked at last-member teardown, crash-journaled. Inert without\n`atiadlxx.dll`. Orthogonal to `preset`; default off." })), "game_session": Schema.optionalKey(Schema.suspend((): Schema.Codec<GameSession> => GameSession).annotate({ "description": "Game-launch routing. Orthogonal to `preset`; `#[serde(default)]` is\n`Dedicated`. A saved file always names its value and keeps it." })), "identity": Schema.optionalKey(Identity), "keep_alive": Schema.optionalKey(KeepAlive), "keep_monitors": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "Connectors that stay lit while streaming, even under `exclusive`\n(`design/web-console-overhaul.md` §5.5).\n\nThe shared-desktop case the all-or-nothing topology axis cannot express: the\ncouch TV streams on the sole screen while the desk monitor stays usable. Only\nmeaningful under `exclusive` — nothing else turns a monitor off." })), "launch_workspace": Schema.optionalKey(Schema.suspend((): Schema.Codec<WorkspacePlacement> => WorkspacePlacement).annotate({ "description": "Default for a launch whose library entry names no `on_window.workspace`.\nOrthogonal to `preset`; `#[serde(default)]` is `own`, so an older\n`display-settings.json` opts in with the rest." })), "layout": Schema.optionalKey(Layout), "max_displays": Schema.optionalKey(Schema.Number.annotate({ "description": "Simultaneous live virtual displays. Clamped to `1..=16` (connector ceiling).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "mode_conflict": Schema.optionalKey(ModeConflict), "pnp_disable_monitors": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Windows: disable the PnP nodes of the physical monitors the isolate\nswitched off, for the stream; re-enabled at teardown. Persistent so a\nre-HPD stays off. Inactive externals are [`standby_sink_neutralise`]'s.\nA crash journal re-enables leftovers. Orthogonal to `preset`; default\non, and a v1 file migrates to on." })), "preset": Schema.optionalKey(Preset), "screen": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<DisplayTarget> => DisplayTarget).annotate({ "description": "What a device with no `screen` of its own streams; absent is its own screen.\nHost-wide, orthogonal to `preset`. `PUNKTFUNK_CAPTURE_MONITOR` overrides it so\n`host.env` can pin without a console write undoing it." }), Schema.Null], { mode: "oneOf" })), "topology": Schema.optionalKey(Topology), "version": Schema.optionalKey(Schema.Number.annotate({ "description": "Schema version. Unknown versions load best-effort\n([`DisplayPolicyStore::load_from`] warns) and write pins current.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "File + mgmt GET/PUT shape. When [`preset`](Self::preset) is not\n[`Preset::Custom`], explicit fields are ignored; [`effective`](Self::effective)\nresolves both to [`EffectivePolicy`].", "identifier": "DisplayPolicy" })
export type DisplayStateResponse = { readonly "displays": ReadonlyArray<ApiDisplayInfo>, readonly "shared_screen": SharedScreen } & { readonly [x: string]: Schema.Json }
export const DisplayStateResponse = Schema.StructWithRest(Schema.Struct({ "displays": Schema.Array(ApiDisplayInfo), "shared_screen": SharedScreen }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "DisplayStateResponse" })
export type DisplayTargets = { readonly "host_default": DisplayTarget, readonly "locked": boolean, readonly "may_choose": boolean, readonly "role"?: ScreenRoles | null, readonly "targets": ReadonlyArray<ScreenRow>, readonly "yours"?: DisplayTarget | null } & { readonly [x: string]: Schema.Json }
export const DisplayTargets = Schema.StructWithRest(Schema.Struct({ "host_default": Schema.suspend((): Schema.Codec<DisplayTarget> => DisplayTarget).annotate({ "description": "What a device with no screen of its own streams." }), "locked": Schema.Boolean.annotate({ "description": "`PUNKTFUNK_CAPTURE_MONITOR` fixes the screen for every device." }), "may_choose": Schema.Boolean.annotate({ "description": "Whether the caller may choose the screen: a paired device's `GRANT_DISPLAY`, always on\nthe operator and plugin lanes. A device's write without it is 403." }), "role": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ScreenRoles> => ScreenRoles).annotate({ "description": "The roles a device's own screen takes on this desk. Absent on a contract seat, a host\nwith no mirror backend, a gamescope session, and a desktop that lists no physical\nmonitor." }), Schema.Null], { mode: "oneOf" })), "targets": Schema.Array(ScreenRow), "yours": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<DisplayTarget> => DisplayTarget).annotate({ "description": "What the calling device is set to, before a taken or missing monitor falls back to its\nown screen. A screen it set itself counts only while `may_choose`. Null on the operator\nand plugin lanes." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "What a device may stream (`GET /display/targets`).", "identifier": "DisplayTargets" })
export type DownloadsReport = { readonly "downloads": ReadonlyArray<DownloadReport> } & { readonly [x: string]: Schema.Json }
export const DownloadsReport = Schema.StructWithRest(Schema.Struct({ "downloads": Schema.Array(DownloadReport) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A plugin's downloads: every title it is downloading, paused or just finished.", "identifier": "DownloadsReport" })
export type HookEntry = { readonly "debounce_ms"?: number, readonly "disabled"?: boolean, readonly "elevated"?: boolean, readonly "filter"?: HookFilter | null, readonly "hmac_secret_file"?: string | null, readonly "hold"?: boolean, readonly "on": string, readonly "run"?: string | null, readonly "timeout_s"?: number, readonly "webhook"?: string | null } & { readonly [x: string]: Schema.Json }
export const HookEntry = Schema.StructWithRest(Schema.Struct({ "debounce_ms": Schema.optionalKey(Schema.Number.annotate({ "description": "Minimum interval between firings, in milliseconds. 0 = fire every time. A `hold` ignores it.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "disabled": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Switched off: the hook stays in the list and never runs." })), "elevated": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Windows: `run` gets the signed-in administrator's full token, with no UAC prompt. Runs\nonly after an administrator ran `punktfunk-host hooks elevated on`." })), "filter": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<HookFilter> => HookFilter).annotate({ "description": "Exact-match constraints; every present field must match." }), Schema.Null], { mode: "oneOf" })), "hmac_secret_file": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "HMAC secret file (`X-Punktfunk-Signature: sha256=<hex>`). Warns if world-readable." })), "hold": Schema.optionalKey(Schema.Boolean.annotate({ "description": "What `on` names waits for this hook, up to `timeout_s`: the launch for `game.launching`,\nthe machine's sleep for `host.sleeping`. No other kind takes it." })), "on": Schema.String.annotate({ "description": "Exact kind (`stream.started`) or `domain.*` prefix; same vocabulary as SSE `?kinds=`." }), "run": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Detached shell command: event JSON on stdin, `PF_EVENT_*` env." })), "timeout_s": Schema.optionalKey(Schema.Number.annotate({ "description": "Exec timeout in seconds (1–600, default 30); the process group is killed on expiry.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "webhook": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One hook: `run` and/or `webhook` when `on` (+ `filter`) matches.", "identifier": "HookEntry" })
export type HostEvent = { readonly "client": ClientRef, readonly "kind": "client.connected", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "client": ClientRef, readonly "kind": "client.disconnected", readonly "reason": DisconnectReason, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "session.started", readonly "session": SessionRef, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "session.ended", readonly "session": SessionRef, readonly "summary": SessionSummary, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "stream.started", readonly "stream": StreamRef, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "stream.stopped", readonly "stream": StreamRef, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "game": GameRefPayload, readonly "hold"?: string, readonly "kind": "game.launching", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "game": GameRefPayload, readonly "kind": "game.running", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "app_id": string, readonly "game": GameRefPayload, readonly "kind": "game.window", readonly "title": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "game": GameRefPayload, readonly "kind": "game.exited", readonly "reason": GameEndReason, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device": DeviceRef, readonly "kind": "pairing.pending", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device": DeviceRef, readonly "kind": "pairing.completed", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device": DeviceRef, readonly "kind": "pairing.denied", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device": DeviceRef, readonly "expires_unix"?: number | null, readonly "grants": number, readonly "kind": "access.granted", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device": DeviceRef, readonly "expires_unix"?: number | null, readonly "grants": number, readonly "kind": "access.changed", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device": DeviceRef, readonly "kind": "access.expired", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device": DeviceRef, readonly "kind": "access.refused", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "code": string, readonly "device": DeviceRef, readonly "invite": string, readonly "kind": "invite.knock", readonly "knock": string, readonly "platform": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "backend": string, readonly "kind": "display.created", readonly "mode": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "count": number, readonly "kind": "display.released", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "library.changed", readonly "source": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "channel": string, readonly "install_kind": string, readonly "kind": "update.available", readonly "version": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "from": string, readonly "kind": "update.applied", readonly "to": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "id": string, readonly "kind": "emulators.changed", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "app": string, readonly "kind": "downloads.changed", readonly "state": string, readonly "title": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "id": string, readonly "kind": "plugins.changed", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "store.changed", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "ids": ReadonlyArray<string>, readonly "kind": "settings.changed", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "device"?: DeviceRef | null, readonly "id": string, readonly "kind": "action.invoked", readonly "outcome": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "gamestream": boolean, readonly "kind": "host.started", readonly "version": string, readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "host.stopping", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json } | { readonly "kind": "host.sleeping", readonly "schema": number, readonly "seat"?: string, readonly "seq": number, readonly "ts_ms": number } & { readonly [x: string]: Schema.Json }
export const HostEvent = Schema.Union([Schema.StructWithRest(Schema.Struct({ "client": ClientRef, "kind": Schema.Literal("client.connected"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "client": ClientRef, "kind": Schema.Literal("client.disconnected"), "reason": DisconnectReason, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("session.started"), "session": SessionRef, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("session.ended"), "session": SessionRef, "summary": Schema.suspend((): Schema.Codec<SessionSummary> => SessionSummary).annotate({ "description": "Every number the host has for the finished session, including why it ended." }), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("stream.started"), "stream": StreamRef, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("stream.stopped"), "stream": StreamRef, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "game": GameRefPayload, "hold": Schema.optionalKey(Schema.String.annotate({ "description": "On a made seat, or on a Windows seat, whose launches wait for the box's plugins: the\nlaunch also waits for the host with the plugins to `POST /game/holds/{hold}/release`.\nAbsent everywhere else, including a seat on a person's own Linux account." })), "kind": Schema.Literal("game.launching"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Fires before the host spawns a launched game, never on adopt. Plugins and hooks that\nhold this stage run first ([`crate::holds`])." }), Schema.StructWithRest(Schema.Struct({ "game": GameRefPayload, "kind": Schema.Literal("game.running"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Fires once the host has seen the game process, not merely spawned its launcher." }), Schema.StructWithRest(Schema.Struct({ "app_id": Schema.String.annotate({ "description": "Wayland `app_id` or X11 class; `steam_app_<id>` under gamescope; empty on Windows." }), "game": GameRefPayload, "kind": Schema.Literal("game.window"), "title": Schema.String.annotate({ "description": "Title the compositor or the desktop reports for that window." }), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Fires when the game's own window reaches the screen, which is often far\nlater than its process: a Proton prefix build, a splash on a black\nwindow, an emulator loading a ROM." }), Schema.StructWithRest(Schema.Struct({ "game": GameRefPayload, "kind": Schema.Literal("game.exited"), "reason": GameEndReason, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "device": DeviceRef, "kind": Schema.Literal("pairing.pending"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "device": DeviceRef, "kind": Schema.Literal("pairing.completed"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "device": DeviceRef, "kind": Schema.Literal("pairing.denied"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "device": DeviceRef, "expires_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null]).annotate({ "description": "Host wall-clock unix seconds; absent = permanent." })), "grants": Schema.Number.annotate({ "description": "`GRANT_*` bits; reserved bits already cleared.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "kind": Schema.Literal("access.granted"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Explicit operator choice (`add_with_access(Some)`). A pairing with no choice\nemits only `pairing.completed` — see `design/per-client-access.md`." }), Schema.StructWithRest(Schema.Struct({ "device": DeviceRef, "expires_unix": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), Schema.Null])), "grants": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "kind": Schema.Literal("access.changed"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Post-pairing edit (console sheet / extend / expire-now), not the original grant." }), Schema.StructWithRest(Schema.Struct({ "device": DeviceRef, "kind": Schema.Literal("access.expired"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Deadline fire on a live session. A device with no session expires silently." }), Schema.StructWithRest(Schema.Struct({ "device": DeviceRef, "kind": Schema.Literal("access.refused"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A listed device tried to connect with a P-256 key, which this host no longer accepts. Its\napp needs an update, or it pairs again. Once a device until the host restarts." }), Schema.StructWithRest(Schema.Struct({ "code": Schema.String.annotate({ "description": "The code the device shows its user, to compare before approving." }), "device": DeviceRef, "invite": Schema.String.annotate({ "description": "The invite's id." }), "kind": Schema.Literal("invite.knock"), "knock": Schema.String.annotate({ "description": "The knock's id, which the approve and deny routes take." }), "platform": Schema.String, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A device asks to be let in through a friend invite, once per device and invite. Its name,\nits platform and its fingerprint are its own claims until a handshake proves them." }), Schema.StructWithRest(Schema.Struct({ "backend": Schema.String.annotate({ "description": "`VirtualDisplay::name` of the backend that minted it." }), "kind": Schema.Literal("display.created"), "mode": Schema.String.annotate({ "description": "`WxH@Hz`." }), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "count": Schema.Number.annotate({ "description": "How many kept displays this release retired.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "kind": Schema.Literal("display.released"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("library.changed"), "source": Schema.String.annotate({ "description": "`\"manual\"`, a provider id, or `\"box\"` when a door's copy of the owner's library moves." }), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "channel": Schema.String.annotate({ "description": "`stable` or `canary`." }), "install_kind": Schema.String.annotate({ "description": "`apt`, `windows-installer`, … so a hook can hint how to update without a second call." }), "kind": Schema.Literal("update.available"), "version": Schema.String, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Once per discovered version; a steady \"newer exists\" does not re-fire on every refresh." }), Schema.StructWithRest(Schema.Struct({ "from": Schema.String, "kind": Schema.Literal("update.applied"), "to": Schema.String, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Boot-time reconciliation by the NEW binary after a successful apply." }), Schema.StructWithRest(Schema.Struct({ "id": Schema.String, "kind": Schema.Literal("emulators.changed"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A managed emulator was installed or removed. Re-read `GET /api/v1/emulators`." }), Schema.StructWithRest(Schema.Struct({ "app": Schema.String.annotate({ "description": "Library id, as `GET /library` lists it." }), "kind": Schema.Literal("downloads.changed"), "state": Schema.String.annotate({ "description": "The download's state, or `removed` after an uninstall. On a seat's host `wanted`: a\nlaunch there waits for the box to download the title." }), "title": Schema.String, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A title's download changed state, or its files were removed. Re-read `GET /api/v1/downloads`." }), Schema.StructWithRest(Schema.Struct({ "id": Schema.String.annotate({ "description": "Plugin that registered, restarted, deregistered, or lease-expired. Re-read `GET /api/v1/plugins`." }), "kind": Schema.Literal("plugins.changed"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("store.changed"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Payload-free: the store is a join. Re-read `GET /api/v1/store/catalog` / `…/installed`." }), Schema.StructWithRest(Schema.Struct({ "ids": Schema.Array(Schema.String).annotate({ "description": "Setting ids the write named." }), "kind": Schema.Literal("settings.changed"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The operator changed host settings. Re-read `GET /api/v1/host/settings`." }), Schema.StructWithRest(Schema.Struct({ "device": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<DeviceRef> => DeviceRef).annotate({ "description": "Cert-lane invoker; absent for the operator console (admin lane)." }), Schema.Null], { mode: "oneOf" })), "id": Schema.String.annotate({ "description": "`power.sleep`, `power.reboot`, `power.shutdown`, `host.restart`, `display.next`." }), "kind": Schema.Literal("action.invoked"), "outcome": Schema.String.annotate({ "description": "`accepted`, or `failed: <executor error>`." }), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Emitted on ACCEPT, and again if the executor later fails. A succeeded power\naction ends this process, so \"accepted with no later failure\" is success." }), Schema.StructWithRest(Schema.Struct({ "gamestream": Schema.Boolean, "kind": Schema.Literal("host.started"), "version": Schema.String, "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("host.stopping"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]), Schema.StructWithRest(Schema.Struct({ "kind": Schema.Literal("host.sleeping"), "schema": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "seat": Schema.optionalKey(Schema.String.annotate({ "description": "On a door, the profile whose host raised it: a seat's event, on the door's bus for the\nconsole. Absent on the host's own." })), "seq": Schema.Number.annotate({ "description": "Rises by one per event, past every earlier boot's. Resume with `since = last seen`.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "ts_ms": Schema.Number.annotate({ "description": "Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The machine is about to sleep. A hook that holds this kind finishes first, for as long\nas the OS waits: 5 s on Linux unless raised, about 2 s on Windows, 30 s on macOS." })], { mode: "oneOf" }).annotate({ "description": "Flattened as `\"kind\": \"stream.started\"` plus payload fields.", "identifier": "HostEvent" })
export type RecentSessions = { readonly "sessions": ReadonlyArray<SessionSummary> } & { readonly [x: string]: Schema.Json }
export const RecentSessions = Schema.StructWithRest(Schema.Struct({ "sessions": Schema.Array(SessionSummary).annotate({ "description": "Newest first. Bounded in memory and lost on a host restart — this is the last\nfew sessions, not a history." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "RecentSessions" })
export type HostSettingsState = { readonly "env_file": string, readonly "restart_pending": ReadonlyArray<string>, readonly "settings": ReadonlyArray<SettingState> } & { readonly [x: string]: Schema.Json }
export const HostSettingsState = Schema.StructWithRest(Schema.Struct({ "env_file": Schema.String.annotate({ "description": "The file an operator edits to pin a setting.", "examples": ["/home/me/.config/punktfunk/host.env"] }), "restart_pending": Schema.Array(Schema.String).annotate({ "description": "Setting ids waiting for a restart." }), "settings": Schema.Array(SettingState).annotate({ "description": "Rows this host acts on, in page order." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "HostSettingsState" })
export type InviteInfo = { readonly "access_level": string, readonly "access_secs"?: number | null, readonly "created_unix": number, readonly "devices": ReadonlyArray<InviteDevice>, readonly "expires_unix": number, readonly "grants": number, readonly "id": string, readonly "knocks": ReadonlyArray<InviteKnock>, readonly "link": string, readonly "shares_screen": boolean, readonly "state": InviteState, readonly "until_disconnect": boolean, readonly "until_invite_ends": boolean, readonly "web_link": string } & { readonly [x: string]: Schema.Json }
export const InviteInfo = Schema.StructWithRest(Schema.Struct({ "access_level": Schema.String.annotate({ "description": "The mask's name: `full`, `controller`, `view` or `custom`." }), "access_secs": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "How long that device keeps its access, in seconds from when it is let in. `null`: no\nsuch limit." })), "created_unix": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "devices": Schema.Array(InviteDevice).annotate({ "description": "The devices that came through this invite and still have access." }), "expires_unix": Schema.Number.annotate({ "description": "The end, in host wall-clock unix seconds.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })), "grants": Schema.Number.annotate({ "description": "The `GRANT_*` mask a device let in through it gets.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "id": Schema.String.annotate({ "examples": ["5f0c9a1e"] }), "knocks": Schema.Array(InviteKnock).annotate({ "description": "The devices that ask to be let in, oldest first." }), "link": Schema.String.annotate({ "description": "Opens the Punktfunk app." }), "shares_screen": Schema.Boolean.annotate({ "description": "The device joins the stream that is live. While none is, it gets a screen of its own, and\nthe host's monitors stay on." }), "state": Schema.suspend((): Schema.Codec<InviteState> => InviteState).annotate({ "description": "How the invite stands with the invite server." }), "until_disconnect": Schema.Boolean.annotate({ "description": "The device's access also ends once it disconnects." }), "until_invite_ends": Schema.Boolean.annotate({ "description": "The device's access lasts as long as the invite." }), "web_link": Schema.String.annotate({ "description": "The same invite as a web page, for a friend without the app." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One open invite. Its links are as good as a key: whoever has one can ask to be let in.", "identifier": "InviteInfo" })
export type OperatorGameEntry = { readonly "age_ratings"?: ReadonlyArray<string>, readonly "description"?: string | null, readonly "developer"?: string | null, readonly "genres"?: ReadonlyArray<string>, readonly "platform"?: string | null, readonly "players"?: number | null, readonly "publisher"?: string | null, readonly "region"?: string | null, readonly "release_year"?: number | null, readonly "tags"?: ReadonlyArray<string>, readonly "art": Artwork, readonly "filled"?: { readonly [x: string]: string }, readonly "first_seen_unix_ms"?: number, readonly "icon"?: string | null, readonly "id": string, readonly "ids"?: { readonly [x: string]: string }, readonly "install"?: Install | null, readonly "launch"?: LaunchSpec | null, readonly "on_window"?: OnWindow, readonly "overrides"?: GameOverrides | null, readonly "own"?: boolean, readonly "provider"?: string | null, readonly "role"?: GameRole, readonly "stats"?: EntryStats | null, readonly "store": string, readonly "title": string, readonly "accounts"?: ReadonlyArray<string>, readonly "age_limit"?: AgeStanding | null, readonly "by_account"?: AccountStanding | null, readonly "hidden"?: boolean, readonly "profile"?: ProfileValues | null } & { readonly [x: string]: Schema.Json }
export const OperatorGameEntry = Schema.StructWithRest(Schema.Struct({ "age_ratings": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "What age boards gave the title: `PEGI 3`, `7`, `12`, `16`, `18`; `ESRB E`, `E10+`, `T`,\n`M`, `AO`; `USK 0`, `6`, `12`, `16`, `18`. Any other name is dropped. A profile's age\nlimit goes by them.", "examples": [["PEGI 12", "ESRB T"]] })), "description": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "developer": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "genres": Schema.optionalKey(Schema.Array(Schema.String)), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`\"PS2\"`, `\"Xbox 360\"`, `\"SNES\"`, … Installed-store scanners stamp `\"PC\"`;\n`GET /library?platform=` filters on it (case-insensitive).", "examples": ["PS2"] })), "players": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "publisher": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "region": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "release_year": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Year of first release — the granularity metadata sources agree on.", "examples": [2001] })), "tags": Schema.optionalKey(Schema.Array(Schema.String)), "art": Artwork, "filled": Schema.optionalKey(Schema.Record(Schema.String, Schema.String).annotate({ "description": "Where each borrowed value came from: art slot or meta field → source id, or `pick`\n([`PICK`]). Values the entry carried itself are absent. Not sent to paired clients." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "first_seen_unix_ms": Schema.optionalKey(Schema.Number.annotate({ "description": "Unix ms this host first listed the title, kept when it leaves and returns. 0 for one\nlisted before the host kept the time. Absent on the Game Mode tile.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "icon": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Brand-mark token (`steam`, `heroic`) — never bytes or a URL. See [`is_icon_token`].\n\nThe art proxy serves raster only ([`art::local_art_bytes`] refuses SVG as\nscript-capable XML), so the mark stays a name the client already ships.", "examples": ["steam"] })), "id": Schema.String.annotate({ "description": "Stable, store-qualified id (`steam:570`, `custom:<id>`); `library_id_for` mints a\nstored row's.", "examples": ["steam:570"] }), "ids": Schema.optionalKey(Schema.Record(Schema.String, Schema.String).annotate({ "description": "Catalog ids a metadata source matches on (`steam`, `gog`, `libretro`, `sgdb` → value),\nset by the plugin that lists the entry. Not sent to paired clients." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "install": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<Install> => Install).annotate({ "description": "Whether the title's files are on this host. Absent means they are." }), Schema.Null], { mode: "oneOf" })), "launch": Schema.optionalKey(Schema.Union([LaunchSpec, Schema.Null], { mode: "oneOf" })), "on_window": Schema.optionalKey(Schema.suspend((): Schema.Codec<OnWindow> => OnWindow).annotate({ "description": "Which workspace this title's windows open on, where the compositor can\nplace them ([`OnWindow`])." })), "overrides": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<GameOverrides> => GameOverrides).annotate({ "description": "The stream settings this host sets for the title (`overrides.rs`), resolved: its own, a\nshared override's with that one's `name`, or its source's. Joined at read time." }), Schema.Null], { mode: "oneOf" })), "own": Schema.optionalKey(Schema.Boolean.annotate({ "description": "One of the profile in view's own titles (`own:` id). Its seat host keeps how it starts;\nanywhere else it is a name and a picture, and starts nothing." })), "provider": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Plugin that owns this entry; `None` when no plugin on this host does: an operator's row,\nthe Game Mode tile, a seat's own title as the box lists it.\n`GET /library?provider=` filters on it." })), "role": Schema.optionalKey(GameRole), "stats": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<EntryStats> => EntryStats).annotate({ "description": "Play stats, once this host has launched the title (`stats.rs`). Joined at read\ntime from `library-stats.json`, never stored on the entry." }), Schema.Null], { mode: "oneOf" })), "store": Schema.String.annotate({ "description": "Which store surfaced it: the claimed store (`\"steam\"`), `\"custom\"` for a row with no\nclaim, `\"host\"` for the host's own Game Mode tile.", "examples": ["steam"] }), "title": Schema.String, "accounts": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The names of the launcher accounts the title belongs to. Absent when every account on this\nhost has it." })), "age_limit": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AgeStanding> => AgeStanding).annotate({ "description": "With a profile in view that has an age limit: `held` back by it, or `allowed` past it.\nAbsent for a title within the limit." }), Schema.Null], { mode: "oneOf" })), "by_account": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AccountStanding> => AccountStanding).annotate({ "description": "Why the accounts the profile in view plays as leave the title out. Absent when it shows." }), Schema.Null], { mode: "oneOf" })), "hidden": Schema.optionalKey(Schema.Boolean.annotate({ "description": "Set by [`set_entry_hidden`]. Omitted when false so the shape only grows for hidden titles.\nWith a profile in view (`as`), the profile hid it: a title the box hides is not listed." })), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileValues> => ProfileValues).annotate({ "description": "With a profile in view, the values on this row that are the profile's own." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A library entry plus the operator's view of it — whether they hid it.\n\nA field on [`GameEntry`] would leak onto every lane: `GET /library` returns\n`Vec<GameEntry>` except on the operator's lane, so a hidden flag cannot\nreach a paired client. `flatten` keeps the wire a plain entry plus one key.", "identifier": "OperatorGameEntry" })
export type CustomInput = { readonly "age_ratings"?: ReadonlyArray<string>, readonly "description"?: string | null, readonly "developer"?: string | null, readonly "genres"?: ReadonlyArray<string>, readonly "platform"?: string | null, readonly "players"?: number | null, readonly "publisher"?: string | null, readonly "region"?: string | null, readonly "release_year"?: number | null, readonly "tags"?: ReadonlyArray<string>, readonly "art"?: Artwork, readonly "audio"?: AudioPolicy | null, readonly "detect"?: DetectHint | null, readonly "icon"?: string | null, readonly "launch"?: LaunchSpec | null, readonly "on_window"?: OnWindow | null, readonly "prep"?: ReadonlyArray<PrepCmd> | null, readonly "role"?: GameRole, readonly "title": string } & { readonly [x: string]: Schema.Json }
export const CustomInput = Schema.StructWithRest(Schema.Struct({ "age_ratings": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "What age boards gave the title: `PEGI 3`, `7`, `12`, `16`, `18`; `ESRB E`, `E10+`, `T`,\n`M`, `AO`; `USK 0`, `6`, `12`, `16`, `18`. Any other name is dropped. A profile's age\nlimit goes by them.", "examples": [["PEGI 12", "ESRB T"]] })), "description": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "developer": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "genres": Schema.optionalKey(Schema.Array(Schema.String)), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`\"PS2\"`, `\"Xbox 360\"`, `\"SNES\"`, … Installed-store scanners stamp `\"PC\"`;\n`GET /library?platform=` filters on it (case-insensitive).", "examples": ["PS2"] })), "players": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "publisher": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "region": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "release_year": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Year of first release — the granularity metadata sources agree on.", "examples": [2001] })), "tags": Schema.optionalKey(Schema.Array(Schema.String)), "art": Schema.optionalKey(Artwork), "audio": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AudioPolicy> => AudioPolicy).annotate({ "description": "Absent on an update keeps the stored policy; `{\"sessions\":\"all\"}` clears it." }), Schema.Null], { mode: "oneOf" })), "detect": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<DetectHint> => DetectHint).annotate({ "description": "Absent on an update keeps the stored hint, as with `prep`." }), Schema.Null], { mode: "oneOf" })), "icon": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Brand token. A hand-added \"Steam\" tile can look like one. See [`GameEntry::icon`]." })), "launch": Schema.optionalKey(Schema.Union([LaunchSpec, Schema.Null], { mode: "oneOf" })), "on_window": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<OnWindow> => OnWindow).annotate({ "description": "Absent on an update keeps the stored placement, as with `prep`." }), Schema.Null], { mode: "oneOf" })), "prep": Schema.optionalKey(Schema.Union([Schema.Array(PrepCmd), Schema.Null]).annotate({ "description": "Run as the host user; operator-privileged. See [`privileged_field`]. Absent on an\nupdate keeps the stored list: a writer that never read it must not clear it." })), "role": Schema.optionalKey(Schema.suspend((): Schema.Codec<GameRole> => GameRole).annotate({ "description": "A hand-added launcher tile is legal without installing the matching plugin." })), "title": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Flattened [`GameMeta`]. Replaced wholesale on update — an edit must send every field it wants kept.", "identifier": "CustomInput" })
export type CustomEntry = { readonly "accounts"?: ReadonlyArray<string>, readonly "hidden_by"?: ReadonlyArray<string>, readonly "age_ratings"?: ReadonlyArray<string>, readonly "description"?: string | null, readonly "developer"?: string | null, readonly "genres"?: ReadonlyArray<string>, readonly "platform"?: string | null, readonly "players"?: number | null, readonly "publisher"?: string | null, readonly "region"?: string | null, readonly "release_year"?: number | null, readonly "tags"?: ReadonlyArray<string>, readonly "art"?: Artwork, readonly "audio"?: AudioPolicy | null, readonly "detect"?: DetectHint, readonly "external_id"?: string | null, readonly "icon"?: string | null, readonly "id": string, readonly "ids"?: { readonly [x: string]: string }, readonly "install"?: Install | null, readonly "launch"?: LaunchSpec | null, readonly "on_window"?: OnWindow, readonly "person"?: boolean, readonly "prep"?: ReadonlyArray<PrepCmd>, readonly "provider"?: string | null, readonly "role"?: GameRole, readonly "store"?: string | null, readonly "title": string } & { readonly [x: string]: Schema.Json }
export const CustomEntry = Schema.StructWithRest(Schema.Struct({ "accounts": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The accounts the title belongs to. Absent: all of them." }).check(Schema.isUnique().annotate({ "expected": "an array with unique items" }))), "hidden_by": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The accounts that hide the title in the launcher." }).check(Schema.isUnique().annotate({ "expected": "an array with unique items" }))), "age_ratings": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "What age boards gave the title: `PEGI 3`, `7`, `12`, `16`, `18`; `ESRB E`, `E10+`, `T`,\n`M`, `AO`; `USK 0`, `6`, `12`, `16`, `18`. Any other name is dropped. A profile's age\nlimit goes by them.", "examples": [["PEGI 12", "ESRB T"]] })), "description": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "developer": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "genres": Schema.optionalKey(Schema.Array(Schema.String)), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`\"PS2\"`, `\"Xbox 360\"`, `\"SNES\"`, … Installed-store scanners stamp `\"PC\"`;\n`GET /library?platform=` filters on it (case-insensitive).", "examples": ["PS2"] })), "players": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "publisher": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "region": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "release_year": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Year of first release — the granularity metadata sources agree on.", "examples": [2001] })), "tags": Schema.optionalKey(Schema.Array(Schema.String)), "art": Schema.optionalKey(Artwork), "audio": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AudioPolicy> => AudioPolicy).annotate({ "description": "Which sessions hear this title. Absent = every session." }), Schema.Null], { mode: "oneOf" })), "detect": Schema.optionalKey(Schema.suspend((): Schema.Codec<DetectHint> => DetectHint).annotate({ "description": "How to find this title after a command that hands off and exits. Without it the\nhost tracks only the child it spawned." })), "external_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Provider's reconcile key. Present iff `provider` is, so the host `id` can stay put." })), "icon": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Brand token (`steam`, `heroic`) a client draws. Never bytes, never a URL. See [`GameEntry::icon`]." })), "id": Schema.String.annotate({ "description": "Host-assigned row id; the `{id}` in the CRUD path. Not the surfaced library id." }), "ids": Schema.optionalKey(Schema.Record(Schema.String, Schema.String).annotate({ "description": "Catalog ids a metadata source matches on. Set only by provider reconcile." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "install": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<Install> => Install).annotate({ "description": "Whether the title's files are on this host. Set only by provider reconcile." }), Schema.Null], { mode: "oneOf" })), "launch": Schema.optionalKey(Schema.Union([LaunchSpec, Schema.Null], { mode: "oneOf" })), "on_window": Schema.optionalKey(Schema.suspend((): Schema.Codec<OnWindow> => OnWindow).annotate({ "description": "Which workspace this title opens on ([`crate::library::OnWindow`]).\nAbsent follows the host's display policy." })), "person": Schema.optionalKey(Schema.Boolean.annotate({ "description": "A seat host's own title its person wrote, in their own session, or one of their plugins\npublished. On a person's own account a title without it is neither listed nor started.\nSet by the host, never from a body.", "readOnly": true })), "prep": Schema.optionalKey(Schema.Array(PrepCmd).annotate({ "description": "Each `do` runs before launch; each `undo` at session end in reverse ([`crate::hooks::run_prep`])." })), "provider": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Set only by provider reconcile. `None` is a manual row: reconcile never touches it, and\nmanual CRUD refuses provider-owned rows." })), "role": Schema.optionalKey(GameRole), "store": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Store this row was claimed under. `None` surfaces as `custom`. Stamped on the\nrow so id and badge stay correct while [`Catalog::claims`] is being rewritten." })), "title": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One stored row. Same shape the API returns and the console edits.", "identifier": "CustomEntry" })
export type ProviderEntryInput = { readonly "accounts"?: ReadonlyArray<string>, readonly "hidden_by"?: ReadonlyArray<string>, readonly "age_ratings"?: ReadonlyArray<string>, readonly "description"?: string | null, readonly "developer"?: string | null, readonly "genres"?: ReadonlyArray<string>, readonly "platform"?: string | null, readonly "players"?: number | null, readonly "publisher"?: string | null, readonly "region"?: string | null, readonly "release_year"?: number | null, readonly "tags"?: ReadonlyArray<string>, readonly "art"?: Artwork, readonly "audio"?: AudioPolicy | null, readonly "detect"?: DetectHint, readonly "external_id": string, readonly "icon"?: string | null, readonly "ids"?: { readonly [x: string]: string }, readonly "install"?: Install | null, readonly "launch"?: LaunchSpec | null, readonly "on_window"?: OnWindow, readonly "prep"?: ReadonlyArray<PrepCmd>, readonly "role"?: GameRole, readonly "title": string } & { readonly [x: string]: Schema.Json }
export const ProviderEntryInput = Schema.StructWithRest(Schema.Struct({ "accounts": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The accounts the title belongs to. Absent: all of them." }).check(Schema.isUnique().annotate({ "expected": "an array with unique items" }))), "hidden_by": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The accounts that hide the title in the launcher." }).check(Schema.isUnique().annotate({ "expected": "an array with unique items" }))), "age_ratings": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "What age boards gave the title: `PEGI 3`, `7`, `12`, `16`, `18`; `ESRB E`, `E10+`, `T`,\n`M`, `AO`; `USK 0`, `6`, `12`, `16`, `18`. Any other name is dropped. A profile's age\nlimit goes by them.", "examples": [["PEGI 12", "ESRB T"]] })), "description": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "developer": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "genres": Schema.optionalKey(Schema.Array(Schema.String)), "platform": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`\"PS2\"`, `\"Xbox 360\"`, `\"SNES\"`, … Installed-store scanners stamp `\"PC\"`;\n`GET /library?platform=` filters on it (case-insensitive).", "examples": ["PS2"] })), "players": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null])), "publisher": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "region": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "release_year": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Year of first release — the granularity metadata sources agree on.", "examples": [2001] })), "tags": Schema.optionalKey(Schema.Array(Schema.String)), "art": Schema.optionalKey(Artwork), "audio": Schema.optionalKey(Schema.Union([AudioPolicy, Schema.Null], { mode: "oneOf" })), "detect": Schema.optionalKey(Schema.suspend((): Schema.Codec<DetectHint> => DetectHint).annotate({ "description": "Install-dir / process hint. Needed when launch goes through the provider's own client." })), "external_id": Schema.String, "icon": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Brand token a plugin sets on its `launchers(cfg)` tiles. See [`GameEntry::icon`]." })), "ids": Schema.optionalKey(Schema.Record(Schema.String, Schema.String).annotate({ "description": "Catalog ids a metadata source matches on: `steam` → appid, `libretro` →\n`<system>/<No-Intro name>`. Keys `[a-z0-9_]{1,16}`, at most eight; a bad pair is dropped." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "install": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<Install> => Install).annotate({ "description": "Whether the title's files are on this host, for a plugin that serves `/__install`.\nAbsent means they are." }), Schema.Null], { mode: "oneOf" })), "launch": Schema.optionalKey(Schema.Union([LaunchSpec, Schema.Null], { mode: "oneOf" })), "on_window": Schema.optionalKey(Schema.suspend((): Schema.Codec<OnWindow> => OnWindow).annotate({ "description": "Which workspace the title opens on; absent follows the host's display policy." })), "prep": Schema.optionalKey(Schema.Array(PrepCmd).annotate({ "description": "Run as the host user; operator-privileged. See [`privileged_field`]." })), "role": Schema.optionalKey(Schema.suspend((): Schema.Codec<GameRole> => GameRole).annotate({ "description": "Plugins emit `launchers(cfg)` tiles with `role: \"launcher\"`." })), "title": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One title in a provider reconcile payload: [`CustomInput`] plus the provider's required stable key.", "identifier": "ProviderEntryInput" })
export type MetadataInput = { readonly "entries"?: ReadonlyArray<MetadataEntryInput>, readonly "matching"?: Matching } & { readonly [x: string]: Schema.Json }
export const MetadataInput = Schema.StructWithRest(Schema.Struct({ "entries": Schema.optionalKey(Schema.Array(MetadataEntryInput)), "matching": Schema.optionalKey(Matching) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "`PUT /library/metadata/{source}`: the source's whole result.", "identifier": "MetadataInput" })
export type CaptureHealth = { readonly "backend_opened"?: string | null, readonly "class": string, readonly "cooldown_remaining_ms"?: number | null, readonly "current_stage"?: string | null, readonly "detached": number, readonly "dropped_total": number, readonly "encoder_state"?: string | null, readonly "episodes_suppressed": number, readonly "evidence"?: string | null, readonly "last_episode"?: CaptureEpisode | null, readonly "late_frames": boolean, readonly "present_to_arrival_ms"?: number | null, readonly "published_total": number, readonly "source_gap_ms": number, readonly "stall_class"?: string | null } & { readonly [x: string]: Schema.Json }
export const CaptureHealth = Schema.StructWithRest(Schema.Struct({ "backend_opened": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The backend the driver opened: `nvenc` / `amf` / `qsv` / `pyrowave` / `mf`. Absent as above." })), "class": Schema.String.annotate({ "description": "`healthy` / `idle` / `suspect` / `stalled` / `recovering` / `rebuilding` / `secure_desktop`.", "examples": ["healthy"] }), "cooldown_remaining_ms": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "Time left in the post-failure cooldown, while one is in force." })), "current_stage": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The recovery stage running now, while an episode is open." })), "detached": Schema.Number.annotate({ "description": "Encode threads the driver abandoned after a wedge; two opens the driver cycle.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "dropped_total": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "encoder_state": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The driver encoder's own state word: `closed` / `open` / `encoding` / `wedged`.\nAbsent until the session's first `SET_ENCODE`." })), "episodes_suppressed": Schema.Number.annotate({ "description": "Stalled verdicts refused for budget or cooldown since the last episode.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "evidence": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Activity evidence behind the verdict: `input` / `canary`." })), "last_episode": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<CaptureEpisode> => CaptureEpisode).annotate({ "description": "The last closed recovery episode." }), Schema.Null], { mode: "oneOf" })), "late_frames": Schema.Boolean.annotate({ "description": "`present_to_arrival_ms` is past the classifier's bound: frames come late rather than not\nat all. Reported only — no recovery rung fires on it." }), "present_to_arrival_ms": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "The newest access unit's OS present stamp against the moment the host took it." })), "published_total": Schema.Number.annotate({ "description": "Access units the driver published, and frames it dropped at its encode pool.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "source_gap_ms": Schema.Number.annotate({ "description": "Time since the last real source frame.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "stall_class": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "When `class` is `stalled`: `worker` / `encoder` / `presentation` / `driver`." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Per-session capture health (Windows IDD-push): the live classifier verdict, the driver\nencoder's self-report and the last staged-recovery episode.", "identifier": "CaptureHealth" })
export type NetTree = { readonly "entries": ReadonlyArray<NetEntry>, readonly "root": NetStat, readonly "truncated": boolean } & { readonly [x: string]: Schema.Json }
export const NetTree = Schema.StructWithRest(Schema.Struct({ "entries": Schema.Array(NetEntry), "root": NetStat, "truncated": Schema.Boolean.annotate({ "description": "The listing stopped at 200 000 entries or 32 MiB of paths." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The listed path, and what lies below it, depth first.", "identifier": "NetTree" })
export type SeatPublic = { readonly "account"?: string | null, readonly "detail"?: string | null, readonly "detail_id"?: string | null, readonly "detail_params"?: { readonly [x: string]: string }, readonly "in_use"?: InUse, readonly "kind": SeatKind, readonly "mgmt_port"?: number | null, readonly "occupant"?: string | null, readonly "pin"?: string | null, readonly "port": number, readonly "state": SeatState, readonly "take_turns"?: boolean } & { readonly [x: string]: Schema.Json }
export const SeatPublic = Schema.StructWithRest(Schema.Struct({ "account": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The account of a seat on an existing one, for the console's card and its Remove\nsentence. Absent for an account punktfunk made, and to a paired device." })), "detail": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The progress line while `starting`, or why while `unavailable`." })), "detail_id": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The host message `detail` is the English of, worded with `detail_params`." })), "detail_params": Schema.optionalKey(Schema.Record(Schema.String, Schema.String).annotate({ "description": "The values of that message's placeholders, by name." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" }))), "in_use": Schema.optionalKey(Schema.suspend((): Schema.Codec<InUse> => InUse).annotate({ "description": "Who uses it, other than the asking device. Absent when nobody does." })), "kind": Schema.suspend((): Schema.Codec<SeatKind> => SeatKind).annotate({ "description": "Which kind of seat it is." }), "mgmt_port": Schema.optionalKey(Schema.Union([Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), Schema.Null]).annotate({ "description": "The management port of the host on its ledger row, for the console. Absent to a paired\ndevice, and for a profile with no row." })), "occupant": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The device playing on it while `occupied`." })), "pin": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The certificate fingerprint of the host at `port`, hex, when it is a seat's own: a\nclient dialing `port` directly pins it. Absent: the pin of this host." })), "port": Schema.Number.annotate({ "description": "The port to dial for this profile.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "state": SeatState, "take_turns": Schema.optionalKey(Schema.Boolean.annotate({ "description": "A take-turns profile: its own Windows account on the one console, not a host of its own.\nIt dials this host like the owner does, so it has no per-seat library of its own and\nremoving it leaves the Windows account alone." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "A profile's seat right now.", "identifier": "SeatPublic" })
export type SeatsDoctor = { readonly "diagnostics": ReadonlyArray<SeatCheck>, readonly "healthy": boolean } & { readonly [x: string]: Schema.Json }
export const SeatsDoctor = Schema.StructWithRest(Schema.Struct({ "diagnostics": Schema.Array(SeatCheck), "healthy": Schema.Boolean.annotate({ "description": "No check is an `error`." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The seat supervisor's own checks.", "identifier": "SeatsDoctor" })
export type Seating = { readonly "allow_rdp_from_network": boolean, readonly "checks": ReadonlyArray<SeatCheck>, readonly "enabled": boolean, readonly "platform": SeatingPlatform } & { readonly [x: string]: Schema.Json }
export const Seating = Schema.StructWithRest(Schema.Struct({ "allow_rdp_from_network": Schema.Boolean.annotate({ "description": "Windows: seats are on and the network may reach Remote Desktop. Off elsewhere." }), "checks": Schema.Array(SeatCheck).annotate({ "description": "The prerequisites, one each. Empty on `other`." }), "enabled": Schema.Boolean, "platform": Schema.suspend((): Schema.Codec<SeatingPlatform> => SeatingPlatform).annotate({ "description": "`other` has no seats to turn on; `linux` has them while the door is on." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Whether this box runs its profiles in seats of their own, with what turning that on needs.", "identifier": "Seating" })
export type DeskPads = { readonly "pads": ReadonlyArray<DeskPad>, readonly "supported": boolean } & { readonly [x: string]: Schema.Json }
export const DeskPads = Schema.StructWithRest(Schema.Struct({ "pads": Schema.Array(DeskPad), "supported": Schema.Boolean.annotate({ "description": "Whether this host can give a controller to a profile. `false` lists nothing." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "The controllers plugged into this PC.", "identifier": "DeskPads" })
export type SessionSettingsState = { readonly "configured": boolean, readonly "enforced": ReadonlyArray<string>, readonly "settings": SessionSettings } & { readonly [x: string]: Schema.Json }
export const SessionSettingsState = Schema.StructWithRest(Schema.Struct({ "configured": Schema.Boolean.annotate({ "description": "`false` means `settings` are the built-in defaults." }), "enforced": Schema.Array(Schema.String).annotate({ "description": "Axes this build enforces. Empty where the host has no launch path, so the console\ndoes not offer a no-op switch." }), "settings": SessionSettings }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionSettingsState" })
export type SessionRow = { readonly "access_level"?: string | null, readonly "client": string, readonly "client_name"?: string | null, readonly "hdr": boolean, readonly "id"?: number, readonly "join": boolean, readonly "link"?: LinkMinute | null, readonly "mode": string, readonly "monitor"?: string | null, readonly "muted": boolean, readonly "pads": ReadonlyArray<number>, readonly "phase": Phase, readonly "plane": Plane, readonly "preferred_pad_slot"?: number, readonly "preset_name"?: string | null, readonly "profile"?: ProfileRef | null, readonly "seat"?: string | null, readonly "shared_pad_slot"?: number, readonly "shared_path_with"?: ReadonlyArray<number>, readonly "uptime_s": number, readonly "wire"?: number } & { readonly [x: string]: Schema.Json }
export const SessionRow = Schema.StructWithRest(Schema.Struct({ "access_level": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`full` | `controller` | `view` | `custom`, live — not the pairing's stored level.\n`null` on the compat plane, which is ungoverned." })), "client": Schema.String.annotate({ "description": "Fingerprint prefix, or peer IP for an anonymous client." }), "client_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Display name (trust store, else the name the client sent). `null` if nameless." })), "hdr": Schema.Boolean, "id": Schema.optionalKey(Schema.Number.annotate({ "description": "Pass to `DELETE /session/{id}` and friends.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "join": Schema.Boolean.annotate({ "description": "Sharing another session's display rather than owning one. Which session it joined\nis not reported yet — the two registries do not share ids (issue #1095)." }), "link": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<LinkMinute> => LinkMinute).annotate({ "description": "The last closed minute of link health: loss, the recovery frames it cost, and the FEC\nand bitrate bands. `null` in a session's first minute, and on the compat plane." }), Schema.Null], { mode: "oneOf" })), "mode": Schema.String.annotate({ "description": "`WxH@Hz`.", "examples": ["3840x2160@120"] }), "monitor": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The monitor it streams, by its description: its own pick or one it joined. `null` for a\nvirtual display." })), "muted": Schema.Boolean.annotate({ "description": "Audio is held back for this session alone (`PUT /session/{id}/audio`)." }), "pads": Schema.Array(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "OS pad slots this session holds, lowest first. Slot `n` is player `n + 1` to a\nlocal co-op game. Empty while the session has no controller." }), "phase": Schema.suspend((): Schema.Codec<Phase> => Phase).annotate({ "description": "Where the session is. `streaming` for most of its life; `ending` once a stop, a\ngame exit or the client's close has been seen and the row is about to go." }), "plane": Plane, "preferred_pad_slot": Schema.optionalKey(Schema.Number.annotate({ "description": "Player slot the operator picked for this session, 0-based (`PUT\n/session/{id}/player`). `null` = the slot is whichever comes free.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "preset_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Name of the settings preset the client dialled with. Absent for plain settings." })), "profile": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ProfileRef> => ProfileRef).annotate({ "description": "The profile the session plays as. Blank, like `client_name`, for another device's\nsession on the cert lane." }), Schema.Null], { mode: "oneOf" })), "seat": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "To the operator, for a row of a seat: the profile whose seat host runs it, whose proxy\nreaches it. Absent for a row of the host that answers." })), "shared_pad_slot": Schema.optionalKey(Schema.Number.annotate({ "description": "Player slot this session's pads share with whoever holds it, 0-based (`PUT\n/session/{id}/player` with `share`). Their buttons and sticks combine on one controller.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "shared_path_with": Schema.optionalKey(Schema.Array(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))).annotate({ "description": "Other live sessions from this client's address — one NAT or tunnel, so most likely one\nnetwork path. Their bitrates adapt independently. Absent when there are none." })), "uptime_s": Schema.Number.annotate({ "description": "Seconds since the stream started.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "wire": Schema.optionalKey(Schema.Number.annotate({ "description": "The punktfunk protocol the session speaks. Absent on the compat plane.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One live session as the Dashboard lists it: who, where, since when, and the state\nthe per-session routes change.", "identifier": "SessionRow" })
export type Capture = { readonly "link"?: ReadonlyArray<LinkMinute>, readonly "meta": CaptureMeta, readonly "samples": ReadonlyArray<StatsSample> } & { readonly [x: string]: Schema.Json }
export const Capture = Schema.StructWithRest(Schema.Struct({ "link": Schema.optionalKey(Schema.Array(LinkMinute).annotate({ "description": "One row per minute of link health per native session, so a freeze report carries the\nloss, recovery and ABR history the bounded log ring may already have evicted. Empty on\na GameStream capture and on recordings older than this field." })), "meta": CaptureMeta, "samples": Schema.Array(StatsSample) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Wire and on-disk shape: summary plus sample time-series.", "identifier": "Capture" })
export type CustomPreset = { readonly "fields": EffectivePolicy, readonly "game_session"?: GameSession, readonly "id": string, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const CustomPreset = Schema.StructWithRest(Schema.Struct({ "fields": EffectivePolicy, "game_session": Schema.optionalKey(Schema.suspend((): Schema.Codec<GameSession> => GameSession).annotate({ "description": "Unlike a built-in preset, applying a custom preset sets this axis." })), "id": Schema.String.annotate({ "description": "Host-assigned, stable for the life of the entry." }), "name": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Operator-named bundle of the six axes plus game-session, stored in\n`<config>/display-presets.json`. Applying one writes a `Custom`\n[`DisplayPolicy`] via `PUT /display/settings`. Editing the catalog never\nmutates the running policy; re-apply to adopt.", "identifier": "CustomPreset" })
export type PresetInfo = { readonly "fields": EffectivePolicy, readonly "id": string, readonly "summary": string } & { readonly [x: string]: Schema.Json }
export const PresetInfo = Schema.StructWithRest(Schema.Struct({ "fields": Schema.suspend((): Schema.Codec<EffectivePolicy> => EffectivePolicy).annotate({ "description": "Same fields a `Custom` policy carries." }), "id": Schema.String.annotate({ "description": "`default` | `gaming-rig` | `shared-desktop` | `hotdesk` | `workstation` | `play-together`." }), "summary": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Picker row. `fields` is the expansion so the console does not hardcode it.", "identifier": "PresetInfo" })
export type CustomPresetInput = { readonly "fields": EffectivePolicy, readonly "game_session"?: GameSession, readonly "name": string } & { readonly [x: string]: Schema.Json }
export const CustomPresetInput = Schema.StructWithRest(Schema.Struct({ "fields": EffectivePolicy, "game_session": Schema.optionalKey(GameSession), "name": Schema.String }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Create/replace body. No `id` — the host owns it.", "identifier": "CustomPresetInput" })
export type HooksConfig = { readonly "hooks"?: ReadonlyArray<HookEntry> } & { readonly [x: string]: Schema.Json }
export const HooksConfig = Schema.StructWithRest(Schema.Struct({ "hooks": Schema.optionalKey(Schema.Array(HookEntry)) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Operator hook config: `hooks.json` and the `/api/v1/hooks` body.", "identifier": "HooksConfig" })
export type InviteList = { readonly "invites": ReadonlyArray<InviteInfo>, readonly "punktfunk_server": string, readonly "server"?: string | null, readonly "unavailable"?: ApiError | null } & { readonly [x: string]: Schema.Json }
export const InviteList = Schema.StructWithRest(Schema.Struct({ "invites": Schema.Array(InviteInfo).annotate({ "description": "Every open invite, oldest first." }), "punktfunk_server": Schema.String.annotate({ "description": "Punktfunk's own invite server, to offer while none is chosen.", "examples": ["invite.punktfunk.unom.io"] }), "server": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The invite server the operator chose, as `host` or `host:port`. `null`: none, and the\nhost contacts no server." })), "unavailable": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<ApiError> => ApiError).annotate({ "description": "Why this host makes no invite now. `null`: it does." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "InviteList" })
export type LibraryPage = { readonly "age_limit"?: string, readonly "age_limits"?: ReadonlyArray<string>, readonly "event_seq"?: number, readonly "items": ReadonlyArray<OperatorGameEntry>, readonly "next_cursor"?: string | null, readonly "not_installed"?: number, readonly "platforms": ReadonlyArray<PlatformCount>, readonly "total": number } & { readonly [x: string]: Schema.Json }
export const LibraryPage = Schema.StructWithRest(Schema.Struct({ "age_limit": Schema.optionalKey(Schema.String.annotate({ "description": "The age limit of the profile in view, on the operator's lane. Absent: none.", "examples": ["PEGI 12"] })), "age_limits": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "The ratings worth narrowing by (`age`) among the titles matching every other filter: each\nboard that rated one, mildest first. Absent when no title has a rating.", "examples": [["PEGI 3", "PEGI 7"]] })), "event_seq": Schema.optionalKey(Schema.Number.annotate({ "description": "The newest event seq when this page was built: pass it as `since` to\n`GET /library/changes` to hear every later change. Absent from an older host.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "items": Schema.Array(OperatorGameEntry), "next_cursor": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Hand back as `cursor` for the page after this one. Absent on the last page." })), "not_installed": Schema.optionalKey(Schema.Number.annotate({ "description": "Titles not installed on this host among those matching every filter but `install`.\nAbsent when there are none." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "platforms": Schema.Array(PlatformCount).annotate({ "description": "Platforms among the titles matching every filter but `platform`, largest first." }), "total": Schema.Number.annotate({ "description": "Titles matching the filters, across every page." }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One page of the library in title order.", "identifier": "LibraryPage" })
export type SessionInfo = { readonly "capture"?: CaptureHealth | null, readonly "fps": number, readonly "height": number, readonly "width": number } & { readonly [x: string]: Schema.Json }
export const SessionInfo = Schema.StructWithRest(Schema.Struct({ "capture": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<CaptureHealth> => CaptureHealth).annotate({ "description": "Live capture health (Windows IDD-push, native plane). Absent on GameStream, on Linux,\nand until the video loop's first publish." }), Schema.Null], { mode: "oneOf" })), "fps": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "height": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "width": Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "identifier": "SessionInfo" })
export type ProfileAdmin = { readonly "accent"?: string | null, readonly "avatar"?: string | null, readonly "display_name": string, readonly "home": Home, readonly "id": string, readonly "last_used_unix": number, readonly "legacy_seat"?: boolean, readonly "owner": boolean, readonly "person"?: boolean, readonly "seat"?: SeatPublic | null, readonly "unlock"?: UnlockNeed | null, readonly "default": boolean, readonly "legacy_device"?: string | null, readonly "lock"?: LockSummary | null, readonly "steam_home"?: boolean } & { readonly [x: string]: Schema.Json }
export const ProfileAdmin = Schema.StructWithRest(Schema.Struct({ "accent": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`#RRGGBB` behind the initials when there is no picture." })), "avatar": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Host-relative URL of the picture." })), "display_name": Schema.String, "home": Schema.suspend((): Schema.Codec<Home> => Home).annotate({ "description": "What a bare connect opens." }), "id": Schema.String.annotate({ "examples": ["9a3f1c2b7e40"] }), "last_used_unix": Schema.Number.annotate({ "description": "When a session last played as it; `0`: never.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "legacy_seat": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The asking device's old seat became this profile. A client takes it without a picker." })), "owner": Schema.Boolean.annotate({ "description": "The box's own session." }), "person": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The asking device is this locked profile's person now: it may hide a title for it\n(`PUT /library/hidden/{id}?as=`) and list what it hides (`GET /library/page?hidden=true`)." })), "seat": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<SeatPublic> => SeatPublic).annotate({ "description": "Its own seat; absent when it plays on the box's own session." }), Schema.Null], { mode: "oneOf" })), "unlock": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<UnlockNeed> => UnlockNeed).annotate({ "description": "What the asking device sends to open it. Every row of `enumerate` has it." }), Schema.Null], { mode: "oneOf" })), "default": Schema.Boolean.annotate({ "description": "Where a device that names no profile lands." }), "legacy_device": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The device whose seat became this profile, lowercase hex." })), "lock": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<LockSummary> => LockSummary).annotate({ "description": "Its lock. Absent for a profile on a person's own account, which opens with its password." }), Schema.Null], { mode: "oneOf" })), "steam_home": Schema.optionalKey(Schema.Boolean.annotate({ "description": "This host keeps a Steam home for it, with that Steam's sign-in and saved games. A removal\nwith `erase` deletes it." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One profile as the console manages it.", "identifier": "ProfileAdmin" })
export type ProfilePublic = { readonly "accent"?: string | null, readonly "avatar"?: string | null, readonly "display_name": string, readonly "home": Home, readonly "id": string, readonly "last_used_unix": number, readonly "legacy_seat"?: boolean, readonly "owner": boolean, readonly "person"?: boolean, readonly "seat"?: SeatPublic | null, readonly "unlock"?: UnlockNeed | null } & { readonly [x: string]: Schema.Json }
export const ProfilePublic = Schema.StructWithRest(Schema.Struct({ "accent": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "`#RRGGBB` behind the initials when there is no picture." })), "avatar": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "Host-relative URL of the picture." })), "display_name": Schema.String, "home": Schema.suspend((): Schema.Codec<Home> => Home).annotate({ "description": "What a bare connect opens." }), "id": Schema.String.annotate({ "examples": ["9a3f1c2b7e40"] }), "last_used_unix": Schema.Number.annotate({ "description": "When a session last played as it; `0`: never.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "legacy_seat": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The asking device's old seat became this profile. A client takes it without a picker." })), "owner": Schema.Boolean.annotate({ "description": "The box's own session." }), "person": Schema.optionalKey(Schema.Boolean.annotate({ "description": "The asking device is this locked profile's person now: it may hide a title for it\n(`PUT /library/hidden/{id}?as=`) and list what it hides (`GET /library/page?hidden=true`)." })), "seat": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<SeatPublic> => SeatPublic).annotate({ "description": "Its own seat; absent when it plays on the box's own session." }), Schema.Null], { mode: "oneOf" })), "unlock": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<UnlockNeed> => UnlockNeed).annotate({ "description": "What the asking device sends to open it. Every row of `enumerate` has it." }), Schema.Null], { mode: "oneOf" })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "One profile as a client's picker shows it.", "identifier": "ProfilePublic" })
export type DisplaySettingsState = { readonly "auto_topology": Topology, readonly "client_enforced": ReadonlyArray<string>, readonly "clients": { readonly [x: string]: ClientOverlay }, readonly "configured": boolean, readonly "custom_presets": ReadonlyArray<CustomPreset>, readonly "effective": EffectivePolicy, readonly "enforced": ReadonlyArray<string>, readonly "presets": ReadonlyArray<PresetInfo>, readonly "settings": DisplayPolicy } & { readonly [x: string]: Schema.Json }
export const DisplaySettingsState = Schema.StructWithRest(Schema.Struct({ "auto_topology": Schema.suspend((): Schema.Codec<Topology> => Topology).annotate({ "description": "What `topology: auto` resolves to on this host, never `auto` (`effective_topology`)." }), "client_enforced": Schema.Array(Schema.String).annotate({ "description": "Overlay fields this build acts on PER DEVICE. Not a subset of `enforced`:\n`max_mode` and `scale` are only here, and an axis can be host-wide and not yet\nper-device. The console must not offer a device control the host would store and\nignore (`design/web-console-overhaul.md` D1)." }), "clients": Schema.Record(Schema.String, ClientOverlay).annotate({ "description": "Stored per-device overlays, so one fetch paints the device rows.\nREAD-ONLY here — writes go to `/display/clients/{fingerprint}`, and the\nPUT below refuses a body carrying this key." }).check(Schema.isPropertyNames(Schema.String).annotate({ "expected": "an object with property names matching the schema" })), "configured": Schema.Boolean.annotate({ "description": "True once `display-settings.json` exists." }), "custom_presets": Schema.Array(CustomPreset).annotate({ "description": "Saved custom presets (`display-presets.json`). Apply via a `Custom` policy of their fields." }), "effective": EffectivePolicy, "enforced": Schema.Array(Schema.String).annotate({ "description": "Names this build acts on (live vs coming-soon). Per-backend nuance is on `/display/state`." }), "presets": Schema.Array(PresetInfo), "settings": Schema.suspend((): Schema.Codec<DisplayPolicy> => DisplayPolicy).annotate({ "description": "Stored policy, or the built-in default when unconfigured." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Stored policy, preset expansions, effective policy, and which options this build enforces.", "identifier": "DisplaySettingsState" })
export type LocalSummary = { readonly "audio_streaming": boolean, readonly "client_name"?: string | null, readonly "conflicts"?: ReadonlyArray<string>, readonly "games"?: ReadonlyArray<string>, readonly "invite_knocks": number, readonly "kept_displays": number, readonly "native_paired_clients": number, readonly "paired_clients": number, readonly "pending_approvals": number, readonly "pin_pending": boolean, readonly "session"?: SessionInfo | null, readonly "update_version"?: string | null, readonly "version": string, readonly "video_streaming": boolean } & { readonly [x: string]: Schema.Json }
export const LocalSummary = Schema.StructWithRest(Schema.Struct({ "audio_streaming": Schema.Boolean.annotate({ "description": "True while audio is streaming (same rule as `video_streaming`)." }), "client_name": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "First live session's display name (trust-store, else connect-time), else a seat's. `null`\nwhen idle or nameless." })), "conflicts": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "Other GameStream hosts on this machine, detected at startup. Running one alongside is unsupported." })), "games": Schema.optionalKey(Schema.Array(Schema.String).annotate({ "description": "Compact labels, the seats' games included (`Hades`, `Hades (closing in 4:12)`). Countdown means the client is gone and the host will end the game when the window closes." })), "invite_knocks": Schema.Number.annotate({ "description": "Devices that ask to join through an invite and are not in yet (count only).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "kept_displays": Schema.Number.annotate({ "description": "Lingering or pinned virtual displays with no live session. Active (in-use) displays are not counted.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "native_paired_clients": Schema.Number.annotate({ "description": "Native-plane pairing count.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "paired_clients": Schema.Number.annotate({ "description": "GameStream paired-cert count.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "pending_approvals": Schema.Number.annotate({ "description": "Native pairing knocks awaiting the operator's approval (count only).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "pin_pending": Schema.Boolean.annotate({ "description": "GameStream pairing is waiting for a PIN." }), "session": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<SessionInfo> => SessionInfo).annotate({ "description": "GameStream launch if present, else the first live native session, else a seat's. `null`\nwhen idle." }), Schema.Null], { mode: "oneOf" })), "update_version": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null]).annotate({ "description": "The newer host version the last update check offers this install. Absent when current,\nunchecked, or checks are off." })), "version": Schema.String.annotate({ "description": "Host version (mirrors `/health`)." }), "video_streaming": Schema.Boolean.annotate({ "description": "Video streaming on either plane or on a seat. The GameStream flag alone misses native\nsessions." }) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Tray snapshot for loopback.\n`require_auth` admits the tray token from loopback; nothing here is a secret.", "identifier": "LocalSummary" })
export type RuntimeStatus = { readonly "active_sessions": number, readonly "audio"?: AudioWiring | null, readonly "audio_streaming": boolean, readonly "controllers"?: ReadonlyArray<ControllerRow>, readonly "display"?: DisplayHealth | null, readonly "downloads"?: ReadonlyArray<Download>, readonly "games": ReadonlyArray<ActiveGame>, readonly "grants"?: number, readonly "last_input_s"?: number, readonly "native_paired_clients": number, readonly "paired_clients": number, readonly "pin_pending": boolean, readonly "session"?: SessionInfo | null, readonly "session_id"?: number, readonly "sessions": ReadonlyArray<SessionRow>, readonly "stream"?: StreamInfo | null, readonly "video_streaming": boolean, readonly "vr"?: boolean } & { readonly [x: string]: Schema.Json }
export const RuntimeStatus = Schema.StructWithRest(Schema.Struct({ "active_sessions": Schema.Number.annotate({ "description": "Live sessions on both planes. Native admits concurrent sessions so this can exceed 1;\n`session`/`stream` are one representative and `sessions` is the list.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "audio": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<AudioWiring> => AudioWiring).annotate({ "description": "Windows audio-wiring verdict; absent off-Windows and before the first pass. Present while idle." }), Schema.Null], { mode: "oneOf" })), "audio_streaming": Schema.Boolean, "controllers": Schema.optionalKey(Schema.Array(ControllerRow).annotate({ "description": "Every device that is a controller for this host and gets no picture, one row each. Not\ncounted in `active_sessions`. Absent when there is none." })), "display": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<DisplayHealth> => DisplayHealth).annotate({ "description": "Windows display state: topology transactions and outstanding device leases. Absent off-Windows." }), Schema.Null], { mode: "oneOf" })), "downloads": Schema.optionalKey(Schema.Array(Download).annotate({ "description": "Titles downloading, queued, paused, or finished in the last ten minutes. A launch hold\njoins its title's row by `app_id`. Absent when there are none." })), "games": Schema.Array(ActiveGame).annotate({ "description": "Launched titles: live sessions' games, `grace` and `detached` rows, the `local` games\nthis host started on its own screen, and launches still waiting for their session.\nEmpty for a desktop-only stream." }), "grants": Schema.optionalKey(Schema.Number.annotate({ "description": "The calling device's live access grants (`GRANT_*` bits); 0 once expired. Absent for\nthe operator, who may do everything.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "last_input_s": Schema.optionalKey(Schema.Number.annotate({ "description": "Seconds since a device last sent input to this host, a stream's start counted as one.\nAbsent before the first, and to a paired device.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "native_paired_clients": Schema.Number.annotate({ "description": "Native-plane pairings (separate store).", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "paired_clients": Schema.Number.annotate({ "description": "GameStream paired-cert count. Native devices are `native_paired_clients`; sum both for the total.", "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })), "pin_pending": Schema.Boolean.annotate({ "description": "Pairing handshake is waiting for a PIN (`POST /api/v1/pair/pin`)." }), "session": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<SessionInfo> => SessionInfo).annotate({ "description": "GameStream launch if present, else the first live native session. `null` when idle.\n`session_id` says which row of `sessions` this is." }), Schema.Null], { mode: "oneOf" })), "session_id": Schema.optionalKey(Schema.Number.annotate({ "description": "Which `sessions` row `session`/`stream` describe. `null` when idle, and while a\nGameStream launch has not reached PLAY.", "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "sessions": Schema.Array(SessionRow).annotate({ "description": "Every live session, one row each — what the per-session routes take an id from." }), "stream": Schema.optionalKey(Schema.Union([Schema.suspend((): Schema.Codec<StreamInfo> => StreamInfo).annotate({ "description": "Active stream parameters of that same session. `null` when idle." }), Schema.Null], { mode: "oneOf" })), "video_streaming": Schema.Boolean, "vr": Schema.optionalKey(Schema.Boolean.annotate({ "description": "This host offers VR: SteamVR is installed, and has the Punktfunk driver or can get it.\nAbsent when it doesn't, and on the door, where each seat's own host says it." })) }), [Schema.Record(Schema.String, Schema.Json.annotate({ "expected": "JSON value" }))]).annotate({ "description": "Live status; changes as sessions start and end.", "identifier": "RuntimeStatus" })
// schemas
export type ListActions200 = ActionList
export const ListActions200 = ActionList
export type ListActions401 = ApiError
export const ListActions401 = ApiError
export type InvokeAction200 = ActionOutcome
export const InvokeAction200 = ActionOutcome
export type InvokeAction401 = ApiError
export const InvokeAction401 = ApiError
export type InvokeAction403 = ApiError
export const InvokeAction403 = ApiError
export type InvokeAction404 = ApiError
export const InvokeAction404 = ApiError
export type InvokeAction409 = ApiError
export const InvokeAction409 = ApiError
export type InvokeAction500 = ApiError
export const InvokeAction500 = ApiError
export type InvokeAction501 = ApiError
export const InvokeAction501 = ApiError
export type PostDeviceChallenge200 = Challenge
export const PostDeviceChallenge200 = Challenge
export type PostDeviceTokenRequestJson = TokenRequest
export const PostDeviceTokenRequestJson = TokenRequest
export type PostDeviceToken200 = TokenGrant
export const PostDeviceToken200 = TokenGrant
export type PostDeviceToken401 = ApiError
export const PostDeviceToken401 = ApiError
export type GetPersonProfile200 = PersonProfile
export const GetPersonProfile200 = PersonProfile
export type GetPersonProfile401 = ApiError
export const GetPersonProfile401 = ApiError
export type GetPersonProfile404 = ApiError
export const GetPersonProfile404 = ApiError
export type GetPersonAvatarParams = { readonly "If-None-Match"?: string }
export const GetPersonAvatarParams = Schema.Struct({ "If-None-Match": Schema.optionalKey(Schema.String) })
export type GetPersonAvatar401 = ApiError
export const GetPersonAvatar401 = ApiError
export type GetPersonAvatar404 = ApiError
export const GetPersonAvatar404 = ApiError
export type OpenPersonSessionRequestJson = PersonTicket
export const OpenPersonSessionRequestJson = PersonTicket
export type OpenPersonSession200 = PersonGrant
export const OpenPersonSession200 = PersonGrant
export type OpenPersonSession401 = ApiError
export const OpenPersonSession401 = ApiError
export type OpenPersonSession429 = ApiError
export const OpenPersonSession429 = ApiError
export type ClosePersonSession401 = ApiError
export const ClosePersonSession401 = ApiError
export type VerifyPersonSessionRequestJson = PersonSessionToken
export const VerifyPersonSessionRequestJson = PersonSessionToken
export type VerifyPersonSession200 = PersonOf
export const VerifyPersonSession200 = PersonOf
export type VerifyPersonSession401 = ApiError
export const VerifyPersonSession401 = ApiError
export type VerifyPersonSession404 = ApiError
export const VerifyPersonSession404 = ApiError
export type ClientLogsList200 = ReadonlyArray<ClientLogMeta>
export const ClientLogsList200 = Schema.Array(ClientLogMeta)
export type ClientLogsList401 = ApiError
export const ClientLogsList401 = ApiError
export type ClientLogsUpload201 = ClientLogUploaded
export const ClientLogsUpload201 = ClientLogUploaded
export type ClientLogsUpload400 = ApiError
export const ClientLogsUpload400 = ApiError
export type ClientLogsUpload403 = ApiError
export const ClientLogsUpload403 = ApiError
export type ClientLogsUpload413 = ApiError
export const ClientLogsUpload413 = ApiError
export type ClientLogsUpload422 = ApiError
export const ClientLogsUpload422 = ApiError
export type ClientLogsUpload500 = ApiError
export const ClientLogsUpload500 = ApiError
export type ClientLogsGet401 = ApiError
export const ClientLogsGet401 = ApiError
export type ClientLogsGet404 = ApiError
export const ClientLogsGet404 = ApiError
export type ClientLogsGet500 = ApiError
export const ClientLogsGet500 = ApiError
export type ClientLogsDelete401 = ApiError
export const ClientLogsDelete401 = ApiError
export type ClientLogsDelete404 = ApiError
export const ClientLogsDelete404 = ApiError
export type ClientLogsDelete500 = ApiError
export const ClientLogsDelete500 = ApiError
export type ListPairedClients200 = ReadonlyArray<PairedClient>
export const ListPairedClients200 = Schema.Array(PairedClient)
export type ListPairedClients401 = ApiError
export const ListPairedClients401 = ApiError
export type UnpairAllClients200 = UnpairAllResult
export const UnpairAllClients200 = UnpairAllResult
export type UnpairAllClients401 = ApiError
export const UnpairAllClients401 = ApiError
export type UnpairClient400 = ApiError
export const UnpairClient400 = ApiError
export type UnpairClient401 = ApiError
export const UnpairClient401 = ApiError
export type UnpairClient404 = ApiError
export const UnpairClient404 = ApiError
export type RenameClientRequestJson = RenameClient
export const RenameClientRequestJson = RenameClient
export type RenameClient200 = PairedClient
export const RenameClient200 = PairedClient
export type RenameClient400 = ApiError
export const RenameClient400 = ApiError
export type RenameClient401 = ApiError
export const RenameClient401 = ApiError
export type RenameClient404 = ApiError
export const RenameClient404 = ApiError
export type ListCompositors200 = ReadonlyArray<AvailableCompositor>
export const ListCompositors200 = Schema.Array(AvailableCompositor)
export type ListCompositors401 = ApiError
export const ListCompositors401 = ApiError
export type GetDiagnostics200 = DiagnosticsReport
export const GetDiagnostics200 = DiagnosticsReport
export type GetDiagnostics401 = ApiError
export const GetDiagnostics401 = ApiError
export type ExportDiagnosticsParams = { readonly "session"?: number, readonly "seat"?: string }
export const ExportDiagnosticsParams = Schema.Struct({ "session": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "seat": Schema.optionalKey(Schema.String) })
export type ExportDiagnostics401 = ApiError
export const ExportDiagnostics401 = ApiError
export type ExportDiagnostics404 = ApiError
export const ExportDiagnostics404 = ApiError
export type ExportDiagnostics409 = ApiError
export const ExportDiagnostics409 = ApiError
export type ExportDiagnostics500 = ApiError
export const ExportDiagnostics500 = ApiError
export type ExportDiagnostics502 = ApiError
export const ExportDiagnostics502 = ApiError
export type RefreshDiagnostics200 = DiagnosticsReport
export const RefreshDiagnostics200 = DiagnosticsReport
export type RefreshDiagnostics401 = ApiError
export const RefreshDiagnostics401 = ApiError
export type GetDisplayClient200 = ClientOverlay
export const GetDisplayClient200 = ClientOverlay
export type GetDisplayClient401 = ApiError
export const GetDisplayClient401 = ApiError
export type SetDisplayClientRequestJson = ClientOverlay
export const SetDisplayClientRequestJson = ClientOverlay
export type SetDisplayClient200 = DisplaySettingsState
export const SetDisplayClient200 = DisplaySettingsState
export type SetDisplayClient400 = ApiError
export const SetDisplayClient400 = ApiError
export type SetDisplayClient401 = ApiError
export const SetDisplayClient401 = ApiError
export type SetDisplayClient403 = ApiError
export const SetDisplayClient403 = ApiError
export type SetDisplayClient422 = ApiError
export const SetDisplayClient422 = ApiError
export type SetDisplayClient500 = ApiError
export const SetDisplayClient500 = ApiError
export type DeleteDisplayClient200 = DisplaySettingsState
export const DeleteDisplayClient200 = DisplaySettingsState
export type DeleteDisplayClient401 = ApiError
export const DeleteDisplayClient401 = ApiError
export type DeleteDisplayClient500 = ApiError
export const DeleteDisplayClient500 = ApiError
export type SetDisplayLayoutRequestJson = DisplayLayoutRequest
export const SetDisplayLayoutRequestJson = DisplayLayoutRequest
export type SetDisplayLayout200 = DisplaySettingsState
export const SetDisplayLayout200 = DisplaySettingsState
export type SetDisplayLayout401 = ApiError
export const SetDisplayLayout401 = ApiError
export type SetDisplayLayout500 = ApiError
export const SetDisplayLayout500 = ApiError
export type GetDisplayMonitors200 = MonitorsResponse
export const GetDisplayMonitors200 = MonitorsResponse
export type GetDisplayMonitors401 = ApiError
export const GetDisplayMonitors401 = ApiError
export type ListCustomPresets200 = ReadonlyArray<CustomPreset>
export const ListCustomPresets200 = Schema.Array(CustomPreset)
export type ListCustomPresets401 = ApiError
export const ListCustomPresets401 = ApiError
export type CreateCustomPresetRequestJson = CustomPresetInput
export const CreateCustomPresetRequestJson = CustomPresetInput
export type CreateCustomPreset201 = CustomPreset
export const CreateCustomPreset201 = CustomPreset
export type CreateCustomPreset400 = ApiError
export const CreateCustomPreset400 = ApiError
export type CreateCustomPreset401 = ApiError
export const CreateCustomPreset401 = ApiError
export type CreateCustomPreset500 = ApiError
export const CreateCustomPreset500 = ApiError
export type UpdateCustomPresetRequestJson = CustomPresetInput
export const UpdateCustomPresetRequestJson = CustomPresetInput
export type UpdateCustomPreset200 = CustomPreset
export const UpdateCustomPreset200 = CustomPreset
export type UpdateCustomPreset400 = ApiError
export const UpdateCustomPreset400 = ApiError
export type UpdateCustomPreset401 = ApiError
export const UpdateCustomPreset401 = ApiError
export type UpdateCustomPreset404 = ApiError
export const UpdateCustomPreset404 = ApiError
export type UpdateCustomPreset500 = ApiError
export const UpdateCustomPreset500 = ApiError
export type DeleteCustomPreset401 = ApiError
export const DeleteCustomPreset401 = ApiError
export type DeleteCustomPreset404 = ApiError
export const DeleteCustomPreset404 = ApiError
export type DeleteCustomPreset500 = ApiError
export const DeleteCustomPreset500 = ApiError
export type ReleaseDisplayRequestJson = ReleaseDisplayRequest
export const ReleaseDisplayRequestJson = ReleaseDisplayRequest
export type ReleaseDisplay200 = ReleaseDisplayResult
export const ReleaseDisplay200 = ReleaseDisplayResult
export type ReleaseDisplay401 = ApiError
export const ReleaseDisplay401 = ApiError
export type GetDisplaySettings200 = DisplaySettingsState
export const GetDisplaySettings200 = DisplaySettingsState
export type GetDisplaySettings401 = ApiError
export const GetDisplaySettings401 = ApiError
export type SetDisplaySettingsRequestJson = DisplayPolicy
export const SetDisplaySettingsRequestJson = DisplayPolicy
export type SetDisplaySettings200 = DisplaySettingsState
export const SetDisplaySettings200 = DisplaySettingsState
export type SetDisplaySettings400 = ApiError
export const SetDisplaySettings400 = ApiError
export type SetDisplaySettings401 = ApiError
export const SetDisplaySettings401 = ApiError
export type SetDisplaySettings500 = ApiError
export const SetDisplaySettings500 = ApiError
export type GetDisplayState200 = DisplayStateResponse
export const GetDisplayState200 = DisplayStateResponse
export type GetDisplayState401 = ApiError
export const GetDisplayState401 = ApiError
export type GetDisplayTargets200 = DisplayTargets
export const GetDisplayTargets200 = DisplayTargets
export type GetDisplayTargets401 = ApiError
export const GetDisplayTargets401 = ApiError
export type GetDownloads200 = ReadonlyArray<Download>
export const GetDownloads200 = Schema.Array(Download)
export type GetDownloads401 = ApiError
export const GetDownloads401 = ApiError
export type GetEmulators200 = ReadonlyArray<EmulatorStatus>
export const GetEmulators200 = Schema.Array(EmulatorStatus)
export type GetEmulators401 = ApiError
export const GetEmulators401 = ApiError
export type GetEmulators500 = ApiError
export const GetEmulators500 = ApiError
export type GetEmulatorRegistry200 = EmulatorRegistry
export const GetEmulatorRegistry200 = EmulatorRegistry
export type GetEmulatorRegistry401 = ApiError
export const GetEmulatorRegistry401 = ApiError
export type GetEmulatorRegistry500 = ApiError
export const GetEmulatorRegistry500 = ApiError
export type AdoptEmulatorRequestJson = AdoptRequest
export const AdoptEmulatorRequestJson = AdoptRequest
export type AdoptEmulator200 = EmulatorCopy | null
export const AdoptEmulator200 = Schema.Union([EmulatorCopy, Schema.Null], { mode: "oneOf" })
export type AdoptEmulator400 = ApiError
export const AdoptEmulator400 = ApiError
export type AdoptEmulator401 = ApiError
export const AdoptEmulator401 = ApiError
export type AdoptEmulator403 = ApiError
export const AdoptEmulator403 = ApiError
export type AdoptEmulator404 = ApiError
export const AdoptEmulator404 = ApiError
export type AdoptEmulator409 = ApiError
export const AdoptEmulator409 = ApiError
export type InstallEmulatorContentRequestJson = ContentRequest
export const InstallEmulatorContentRequestJson = ContentRequest
export type InstallEmulatorContent200 = ReadonlyArray<EmulatorStep>
export const InstallEmulatorContent200 = Schema.Array(EmulatorStep)
export type InstallEmulatorContent400 = ApiError
export const InstallEmulatorContent400 = ApiError
export type InstallEmulatorContent401 = ApiError
export const InstallEmulatorContent401 = ApiError
export type InstallEmulatorContent403 = ApiError
export const InstallEmulatorContent403 = ApiError
export type InstallEmulatorContent404 = ApiError
export const InstallEmulatorContent404 = ApiError
export type GetEmulatorFirmwareParams = { readonly "platform": string, readonly "profile"?: string }
export const GetEmulatorFirmwareParams = Schema.Struct({ "platform": Schema.String, "profile": Schema.optionalKey(Schema.String) })
export type GetEmulatorFirmware200 = FirmwareStatusView | null
export const GetEmulatorFirmware200 = Schema.Union([FirmwareStatusView, Schema.Null], { mode: "oneOf" })
export type GetEmulatorFirmware400 = ApiError
export const GetEmulatorFirmware400 = ApiError
export type GetEmulatorFirmware401 = ApiError
export const GetEmulatorFirmware401 = ApiError
export type GetEmulatorFirmware404 = ApiError
export const GetEmulatorFirmware404 = ApiError
export type GetEmulatorFirmware409 = ApiError
export const GetEmulatorFirmware409 = ApiError
export type InstallEmulator200 = ManagedEmulator
export const InstallEmulator200 = ManagedEmulator
export type InstallEmulator400 = ApiError
export const InstallEmulator400 = ApiError
export type InstallEmulator401 = ApiError
export const InstallEmulator401 = ApiError
export type InstallEmulator403 = ApiError
export const InstallEmulator403 = ApiError
export type InstallEmulator404 = ApiError
export const InstallEmulator404 = ApiError
export type InstallEmulator409 = ApiError
export const InstallEmulator409 = ApiError
export type InstallEmulator500 = ApiError
export const InstallEmulator500 = ApiError
export type InstallEmulator502 = ApiError
export const InstallEmulator502 = ApiError
export type PrepareEmulatorRequestJson = PrepareEmulatorRequest
export const PrepareEmulatorRequestJson = PrepareEmulatorRequest
export type PrepareEmulator200 = ReadonlyArray<PreparedCopy>
export const PrepareEmulator200 = Schema.Array(PreparedCopy)
export type PrepareEmulator400 = ApiError
export const PrepareEmulator400 = ApiError
export type PrepareEmulator401 = ApiError
export const PrepareEmulator401 = ApiError
export type PrepareEmulator403 = ApiError
export const PrepareEmulator403 = ApiError
export type PrepareEmulator404 = ApiError
export const PrepareEmulator404 = ApiError
export type PrepareEmulator500 = ApiError
export const PrepareEmulator500 = ApiError
export type RemoveEmulatorRequestJson = RemoveEmulatorRequest
export const RemoveEmulatorRequestJson = RemoveEmulatorRequest
export type RemoveEmulator401 = ApiError
export const RemoveEmulator401 = ApiError
export type RemoveEmulator403 = ApiError
export const RemoveEmulator403 = ApiError
export type RemoveEmulator404 = ApiError
export const RemoveEmulator404 = ApiError
export type RemoveEmulator409 = ApiError
export const RemoveEmulator409 = ApiError
export type RemoveEmulator500 = ApiError
export const RemoveEmulator500 = ApiError
export type GetEmulatorSavesParams = { readonly "platform": string, readonly "game"?: string, readonly "profile"?: string }
export const GetEmulatorSavesParams = Schema.Struct({ "platform": Schema.String, "game": Schema.optionalKey(Schema.String), "profile": Schema.optionalKey(Schema.String) })
export type GetEmulatorSaves200 = ReadonlyArray<SaveUnitView>
export const GetEmulatorSaves200 = Schema.Array(SaveUnitView)
export type GetEmulatorSaves400 = ApiError
export const GetEmulatorSaves400 = ApiError
export type GetEmulatorSaves401 = ApiError
export const GetEmulatorSaves401 = ApiError
export type GetEmulatorSaves403 = ApiError
export const GetEmulatorSaves403 = ApiError
export type GetEmulatorSaves404 = ApiError
export const GetEmulatorSaves404 = ApiError
export type GetEmulatorSaves409 = ApiError
export const GetEmulatorSaves409 = ApiError
export type ExportEmulatorSavesParams = { readonly "profile"?: string }
export const ExportEmulatorSavesParams = Schema.Struct({ "profile": Schema.optionalKey(Schema.String) })
export type ExportEmulatorSavesRequestJson = ExportUnitsRequest
export const ExportEmulatorSavesRequestJson = ExportUnitsRequest
export type ExportEmulatorSaves200 = ReadonlyArray<ExportedUnitView>
export const ExportEmulatorSaves200 = Schema.Array(ExportedUnitView)
export type ExportEmulatorSaves400 = ApiError
export const ExportEmulatorSaves400 = ApiError
export type ExportEmulatorSaves401 = ApiError
export const ExportEmulatorSaves401 = ApiError
export type ExportEmulatorSaves403 = ApiError
export const ExportEmulatorSaves403 = ApiError
export type ExportEmulatorSaves404 = ApiError
export const ExportEmulatorSaves404 = ApiError
export type ExportEmulatorSaves409 = ApiError
export const ExportEmulatorSaves409 = ApiError
export type ImportEmulatorSavesParams = { readonly "profile"?: string }
export const ImportEmulatorSavesParams = Schema.Struct({ "profile": Schema.optionalKey(Schema.String) })
export type ImportEmulatorSavesRequestJson = ImportUnitsRequest
export const ImportEmulatorSavesRequestJson = ImportUnitsRequest
export type ImportEmulatorSaves200 = ReadonlyArray<EmulatorStep>
export const ImportEmulatorSaves200 = Schema.Array(EmulatorStep)
export type ImportEmulatorSaves400 = ApiError
export const ImportEmulatorSaves400 = ApiError
export type ImportEmulatorSaves401 = ApiError
export const ImportEmulatorSaves401 = ApiError
export type ImportEmulatorSaves403 = ApiError
export const ImportEmulatorSaves403 = ApiError
export type ImportEmulatorSaves404 = ApiError
export const ImportEmulatorSaves404 = ApiError
export type ImportEmulatorSaves409 = ApiError
export const ImportEmulatorSaves409 = ApiError
export type StreamEventsParams = { readonly "since"?: number, readonly "kinds"?: string, readonly "Last-Event-ID"?: string }
export const StreamEventsParams = Schema.Struct({ "since": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "kinds": Schema.optionalKey(Schema.String), "Last-Event-ID": Schema.optionalKey(Schema.String) })
export type StreamEvents200Sse = HostEvent
export const StreamEvents200Sse = HostEvent
export type StreamEvents401 = ApiError
export const StreamEvents401 = ApiError
export type StreamEvents503 = ApiError
export const StreamEvents503 = ApiError
export type RelayEventRequestJson = RelayedEvent
export const RelayEventRequestJson = RelayedEvent
export type RelayEvent400 = ApiError
export const RelayEvent400 = ApiError
export type RelayEvent401 = ApiError
export const RelayEvent401 = ApiError
export type EndGameRequestJson = EndGameRequest
export const EndGameRequestJson = EndGameRequest
export type EndGame200 = EndGameResult
export const EndGame200 = EndGameResult
export type EndGame401 = ApiError
export const EndGame401 = ApiError
export type EndGame403 = ApiError
export const EndGame403 = ApiError
export type EndGame409 = ApiError
export const EndGame409 = ApiError
export type HandOffGameRequestJson = HandoffRequest
export const HandOffGameRequestJson = HandoffRequest
export type HandOffGame200 = HandoffAnswer
export const HandOffGame200 = HandoffAnswer
export type HandOffGame401 = ApiError
export const HandOffGame401 = ApiError
export type HandOffGame404 = ApiError
export const HandOffGame404 = ApiError
export type HandOffGame409 = ApiError
export const HandOffGame409 = ApiError
export type ReportHandoffRequestJson = HandoffEvent
export const ReportHandoffRequestJson = HandoffEvent
export type ReportHandoff401 = ApiError
export const ReportHandoff401 = ApiError
export type ReportHandoff404 = ApiError
export const ReportHandoff404 = ApiError
export type ReportHandoff409 = ApiError
export const ReportHandoff409 = ApiError
export type ReleaseGameHold401 = ApiError
export const ReleaseGameHold401 = ApiError
export type ReleaseGameHold404 = ApiError
export const ReleaseGameHold404 = ApiError
export type LaunchGameRequestJson = LaunchGameRequest
export const LaunchGameRequestJson = LaunchGameRequest
export type LaunchGame200 = LaunchGameResult
export const LaunchGame200 = LaunchGameResult
export type LaunchGame202 = LaunchGameResult
export const LaunchGame202 = LaunchGameResult
export type LaunchGame401 = ApiError
export const LaunchGame401 = ApiError
export type LaunchGame403 = ApiError
export const LaunchGame403 = ApiError
export type LaunchGame404 = ApiError
export const LaunchGame404 = ApiError
export type LaunchGame409 = ApiError
export const LaunchGame409 = ApiError
export type ListGpus200 = GpuState
export const ListGpus200 = GpuState
export type ListGpus401 = ApiError
export const ListGpus401 = ApiError
export type SetGpuPreferenceRequestJson = SetGpuPreference
export const SetGpuPreferenceRequestJson = SetGpuPreference
export type SetGpuPreference200 = GpuState
export const SetGpuPreference200 = GpuState
export type SetGpuPreference400 = ApiError
export const SetGpuPreference400 = ApiError
export type SetGpuPreference401 = ApiError
export const SetGpuPreference401 = ApiError
export type SetGpuPreference409 = ApiError
export const SetGpuPreference409 = ApiError
export type SetGpuPreference500 = ApiError
export const SetGpuPreference500 = ApiError
export type GetHealth200 = Health
export const GetHealth200 = Health
export type GetHooks200 = HooksConfig
export const GetHooks200 = HooksConfig
export type GetHooks401 = ApiError
export const GetHooks401 = ApiError
export type SetHooksRequestJson = HooksConfig
export const SetHooksRequestJson = HooksConfig
export type SetHooks200 = HooksConfig
export const SetHooks200 = HooksConfig
export type SetHooks400 = ApiError
export const SetHooks400 = ApiError
export type SetHooks401 = ApiError
export const SetHooks401 = ApiError
export type SetHooks403 = ApiError
export const SetHooks403 = ApiError
export type SetHooks500 = ApiError
export const SetHooks500 = ApiError
export type GetHostInfo200 = HostInfo
export const GetHostInfo200 = HostInfo
export type GetHostInfo401 = ApiError
export const GetHostInfo401 = ApiError
export type GetPlayingApps200 = PlayingApps
export const GetPlayingApps200 = PlayingApps
export type GetPlayingApps401 = ApiError
export const GetPlayingApps401 = ApiError
export type GetHostSettings200 = HostSettingsState
export const GetHostSettings200 = HostSettingsState
export type GetHostSettings401 = ApiError
export const GetHostSettings401 = ApiError
export type PatchHostSettingsRequestJson = HostSettingsPatch
export const PatchHostSettingsRequestJson = HostSettingsPatch
export type PatchHostSettings200 = HostSettingsState
export const PatchHostSettings200 = HostSettingsState
export type PatchHostSettings400 = ApiError
export const PatchHostSettings400 = ApiError
export type PatchHostSettings401 = ApiError
export const PatchHostSettings401 = ApiError
export type PatchHostSettings500 = ApiError
export const PatchHostSettings500 = ApiError
export type GetHostTheme200 = HostTheme
export const GetHostTheme200 = HostTheme
export type GetHostTheme401 = ApiError
export const GetHostTheme401 = ApiError
export type ListInvites200 = InviteList
export const ListInvites200 = InviteList
export type ListInvites401 = ApiError
export const ListInvites401 = ApiError
export type ListInvites503 = ApiError
export const ListInvites503 = ApiError
export type CreateInviteRequestJson = CreateInvite
export const CreateInviteRequestJson = CreateInvite
export type CreateInvite201 = InviteInfo
export const CreateInvite201 = InviteInfo
export type CreateInvite400 = ApiError
export const CreateInvite400 = ApiError
export type CreateInvite401 = ApiError
export const CreateInvite401 = ApiError
export type CreateInvite409 = ApiError
export const CreateInvite409 = ApiError
export type CreateInvite500 = ApiError
export const CreateInvite500 = ApiError
export type CreateInvite503 = ApiError
export const CreateInvite503 = ApiError
export type OpenInvitePathRequestJson = OpenInvitePath
export const OpenInvitePathRequestJson = OpenInvitePath
export type OpenInvitePath200 = InvitePath
export const OpenInvitePath200 = InvitePath
export type OpenInvitePath400 = ApiError
export const OpenInvitePath400 = ApiError
export type OpenInvitePath401 = ApiError
export const OpenInvitePath401 = ApiError
export type OpenInvitePath409 = ApiError
export const OpenInvitePath409 = ApiError
export type OpenInvitePath503 = ApiError
export const OpenInvitePath503 = ApiError
export type OpenInvitePath504 = ApiError
export const OpenInvitePath504 = ApiError
export type CloseInvite401 = ApiError
export const CloseInvite401 = ApiError
export type CloseInvite404 = ApiError
export const CloseInvite404 = ApiError
export type CloseInvite500 = ApiError
export const CloseInvite500 = ApiError
export type CloseInvite503 = ApiError
export const CloseInvite503 = ApiError
export type ApproveInviteKnock401 = ApiError
export const ApproveInviteKnock401 = ApiError
export type ApproveInviteKnock404 = ApiError
export const ApproveInviteKnock404 = ApiError
export type ApproveInviteKnock409 = ApiError
export const ApproveInviteKnock409 = ApiError
export type ApproveInviteKnock503 = ApiError
export const ApproveInviteKnock503 = ApiError
export type DenyInviteKnock401 = ApiError
export const DenyInviteKnock401 = ApiError
export type DenyInviteKnock404 = ApiError
export const DenyInviteKnock404 = ApiError
export type DenyInviteKnock500 = ApiError
export const DenyInviteKnock500 = ApiError
export type DenyInviteKnock503 = ApiError
export const DenyInviteKnock503 = ApiError
export type GetLibraryParams = { readonly "provider"?: string, readonly "platform"?: string, readonly "as"?: string }
export const GetLibraryParams = Schema.Struct({ "provider": Schema.optionalKey(Schema.String), "platform": Schema.optionalKey(Schema.String), "as": Schema.optionalKey(Schema.String) })
export type GetLibrary200 = ReadonlyArray<OperatorGameEntry>
export const GetLibrary200 = Schema.Array(OperatorGameEntry)
export type GetLibrary401 = ApiError
export const GetLibrary401 = ApiError
export type GetLibrary404 = ApiError
export const GetLibrary404 = ApiError
export type GetLibraryAccountsParams = { readonly "as"?: string }
export const GetLibraryAccountsParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type GetLibraryAccounts200 = ReadonlyArray<SourceAccounts>
export const GetLibraryAccounts200 = Schema.Array(SourceAccounts)
export type GetLibraryAccounts401 = ApiError
export const GetLibraryAccounts401 = ApiError
export type GetLibraryAccounts404 = ApiError
export const GetLibraryAccounts404 = ApiError
export type ChooseLibraryAccountsParams = { readonly "as"?: string }
export const ChooseLibraryAccountsParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type ChooseLibraryAccountsRequestJson = AccountChoice
export const ChooseLibraryAccountsRequestJson = AccountChoice
export type ChooseLibraryAccounts200 = ReadonlyArray<SourceAccounts>
export const ChooseLibraryAccounts200 = Schema.Array(SourceAccounts)
export type ChooseLibraryAccounts401 = ApiError
export const ChooseLibraryAccounts401 = ApiError
export type ChooseLibraryAccounts404 = ApiError
export const ChooseLibraryAccounts404 = ApiError
export type ChooseLibraryAccounts409 = ApiError
export const ChooseLibraryAccounts409 = ApiError
export type ChooseLibraryAccounts500 = ApiError
export const ChooseLibraryAccounts500 = ApiError
export type GetAgeLimitParams = { readonly "as": string }
export const GetAgeLimitParams = Schema.Struct({ "as": Schema.String })
export type GetAgeLimit200 = AgeLimit
export const GetAgeLimit200 = AgeLimit
export type GetAgeLimit401 = ApiError
export const GetAgeLimit401 = ApiError
export type GetAgeLimit404 = ApiError
export const GetAgeLimit404 = ApiError
export type GetAgeLimit409 = ApiError
export const GetAgeLimit409 = ApiError
export type SetAgeLimitParams = { readonly "as": string }
export const SetAgeLimitParams = Schema.Struct({ "as": Schema.String })
export type SetAgeLimitRequestJson = AgeLimitInput
export const SetAgeLimitRequestJson = AgeLimitInput
export type SetAgeLimit200 = AgeLimit
export const SetAgeLimit200 = AgeLimit
export type SetAgeLimit400 = ApiError
export const SetAgeLimit400 = ApiError
export type SetAgeLimit401 = ApiError
export const SetAgeLimit401 = ApiError
export type SetAgeLimit404 = ApiError
export const SetAgeLimit404 = ApiError
export type SetAgeLimit409 = ApiError
export const SetAgeLimit409 = ApiError
export type SetAgeLimit500 = ApiError
export const SetAgeLimit500 = ApiError
export type SetAgeAllowedParams = { readonly "as": string }
export const SetAgeAllowedParams = Schema.Struct({ "as": Schema.String })
export type SetAgeAllowedRequestJson = AllowedToggle
export const SetAgeAllowedRequestJson = AllowedToggle
export type SetAgeAllowed200 = AgeLimit
export const SetAgeAllowed200 = AgeLimit
export type SetAgeAllowed400 = ApiError
export const SetAgeAllowed400 = ApiError
export type SetAgeAllowed401 = ApiError
export const SetAgeAllowed401 = ApiError
export type SetAgeAllowed404 = ApiError
export const SetAgeAllowed404 = ApiError
export type SetAgeAllowed409 = ApiError
export const SetAgeAllowed409 = ApiError
export type SetAgeAllowed500 = ApiError
export const SetAgeAllowed500 = ApiError
export type GetLibraryArtParams = { readonly "as"?: string, readonly "v"?: string, readonly "If-None-Match"?: string }
export const GetLibraryArtParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String), "v": Schema.optionalKey(Schema.String), "If-None-Match": Schema.optionalKey(Schema.String) })
export type GetLibraryArt401 = ApiError
export const GetLibraryArt401 = ApiError
export type GetLibraryArt404 = ApiError
export const GetLibraryArt404 = ApiError
export type StreamLibraryChangesParams = { readonly "since"?: number }
export const StreamLibraryChangesParams = Schema.Struct({ "since": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) })
export type StreamLibraryChanges200Sse = LibraryChange
export const StreamLibraryChanges200Sse = LibraryChange
export type StreamLibraryChanges401 = ApiError
export const StreamLibraryChanges401 = ApiError
export type StreamLibraryChanges403 = ApiError
export const StreamLibraryChanges403 = ApiError
export type StreamLibraryChanges503 = ApiError
export const StreamLibraryChanges503 = ApiError
export type CreateCustomGameRequestJson = CustomInput
export const CreateCustomGameRequestJson = CustomInput
export type CreateCustomGame201 = CustomEntry
export const CreateCustomGame201 = CustomEntry
export type CreateCustomGame400 = ApiError
export const CreateCustomGame400 = ApiError
export type CreateCustomGame401 = ApiError
export const CreateCustomGame401 = ApiError
export type CreateCustomGame403 = ApiError
export const CreateCustomGame403 = ApiError
export type CreateCustomGame500 = ApiError
export const CreateCustomGame500 = ApiError
export type GetCustomGame200 = CustomEntry
export const GetCustomGame200 = CustomEntry
export type GetCustomGame401 = ApiError
export const GetCustomGame401 = ApiError
export type GetCustomGame404 = ApiError
export const GetCustomGame404 = ApiError
export type UpdateCustomGameRequestJson = CustomInput
export const UpdateCustomGameRequestJson = CustomInput
export type UpdateCustomGame200 = CustomEntry
export const UpdateCustomGame200 = CustomEntry
export type UpdateCustomGame400 = ApiError
export const UpdateCustomGame400 = ApiError
export type UpdateCustomGame401 = ApiError
export const UpdateCustomGame401 = ApiError
export type UpdateCustomGame403 = ApiError
export const UpdateCustomGame403 = ApiError
export type UpdateCustomGame404 = ApiError
export const UpdateCustomGame404 = ApiError
export type UpdateCustomGame409 = ApiError
export const UpdateCustomGame409 = ApiError
export type UpdateCustomGame500 = ApiError
export const UpdateCustomGame500 = ApiError
export type DeleteCustomGame401 = ApiError
export const DeleteCustomGame401 = ApiError
export type DeleteCustomGame403 = ApiError
export const DeleteCustomGame403 = ApiError
export type DeleteCustomGame404 = ApiError
export const DeleteCustomGame404 = ApiError
export type DeleteCustomGame409 = ApiError
export const DeleteCustomGame409 = ApiError
export type DeleteCustomGame500 = ApiError
export const DeleteCustomGame500 = ApiError
export type SetLibraryEntryHiddenParams = { readonly "as"?: string }
export const SetLibraryEntryHiddenParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type SetLibraryEntryHiddenRequestJson = HiddenToggle
export const SetLibraryEntryHiddenRequestJson = HiddenToggle
export type SetLibraryEntryHidden200 = HiddenState
export const SetLibraryEntryHidden200 = HiddenState
export type SetLibraryEntryHidden400 = ApiError
export const SetLibraryEntryHidden400 = ApiError
export type SetLibraryEntryHidden401 = ApiError
export const SetLibraryEntryHidden401 = ApiError
export type SetLibraryEntryHidden403 = ApiError
export const SetLibraryEntryHidden403 = ApiError
export type SetLibraryEntryHidden404 = ApiError
export const SetLibraryEntryHidden404 = ApiError
export type SetLibraryEntryHidden500 = ApiError
export const SetLibraryEntryHidden500 = ApiError
export type InstallLibraryEntry202 = Download
export const InstallLibraryEntry202 = Download
export type InstallLibraryEntry401 = ApiError
export const InstallLibraryEntry401 = ApiError
export type InstallLibraryEntry403 = ApiError
export const InstallLibraryEntry403 = ApiError
export type InstallLibraryEntry404 = ApiError
export const InstallLibraryEntry404 = ApiError
export type InstallLibraryEntry409 = ApiError
export const InstallLibraryEntry409 = ApiError
export type InstallLibraryEntry502 = ApiError
export const InstallLibraryEntry502 = ApiError
export type UninstallLibraryEntry401 = ApiError
export const UninstallLibraryEntry401 = ApiError
export type UninstallLibraryEntry403 = ApiError
export const UninstallLibraryEntry403 = ApiError
export type UninstallLibraryEntry404 = ApiError
export const UninstallLibraryEntry404 = ApiError
export type UninstallLibraryEntry409 = ApiError
export const UninstallLibraryEntry409 = ApiError
export type UninstallLibraryEntry502 = ApiError
export const UninstallLibraryEntry502 = ApiError
export type CancelLibraryInstall401 = ApiError
export const CancelLibraryInstall401 = ApiError
export type CancelLibraryInstall404 = ApiError
export const CancelLibraryInstall404 = ApiError
export type CancelLibraryInstall409 = ApiError
export const CancelLibraryInstall409 = ApiError
export type CancelLibraryInstall502 = ApiError
export const CancelLibraryInstall502 = ApiError
export type PauseLibraryInstall401 = ApiError
export const PauseLibraryInstall401 = ApiError
export type PauseLibraryInstall403 = ApiError
export const PauseLibraryInstall403 = ApiError
export type PauseLibraryInstall404 = ApiError
export const PauseLibraryInstall404 = ApiError
export type PauseLibraryInstall409 = ApiError
export const PauseLibraryInstall409 = ApiError
export type PauseLibraryInstall502 = ApiError
export const PauseLibraryInstall502 = ApiError
export type ListLibraryMetadata200 = ReadonlyArray<MetadataSourceInfo>
export const ListLibraryMetadata200 = Schema.Array(MetadataSourceInfo)
export type ListLibraryMetadata401 = ApiError
export const ListLibraryMetadata401 = ApiError
export type SetLibraryMetadataRequestJson = ReadonlyArray<MetadataSourceUpdate>
export const SetLibraryMetadataRequestJson = Schema.Array(MetadataSourceUpdate)
export type SetLibraryMetadata200 = ReadonlyArray<MetadataSourceInfo>
export const SetLibraryMetadata200 = Schema.Array(MetadataSourceInfo)
export type SetLibraryMetadata401 = ApiError
export const SetLibraryMetadata401 = ApiError
export type SetLibraryMetadata500 = ApiError
export const SetLibraryMetadata500 = ApiError
export type PutLibraryMetadataRequestJson = MetadataInput
export const PutLibraryMetadataRequestJson = MetadataInput
export type PutLibraryMetadata200 = MetadataAccepted
export const PutLibraryMetadata200 = MetadataAccepted
export type PutLibraryMetadata400 = ApiError
export const PutLibraryMetadata400 = ApiError
export type PutLibraryMetadata401 = ApiError
export const PutLibraryMetadata401 = ApiError
export type PutLibraryMetadata403 = ApiError
export const PutLibraryMetadata403 = ApiError
export type PutLibraryMetadata500 = ApiError
export const PutLibraryMetadata500 = ApiError
export type DeleteLibraryMetadata200 = MetadataRemoved
export const DeleteLibraryMetadata200 = MetadataRemoved
export type DeleteLibraryMetadata400 = ApiError
export const DeleteLibraryMetadata400 = ApiError
export type DeleteLibraryMetadata401 = ApiError
export const DeleteLibraryMetadata401 = ApiError
export type DeleteLibraryMetadata403 = ApiError
export const DeleteLibraryMetadata403 = ApiError
export type DeleteLibraryMetadata500 = ApiError
export const DeleteLibraryMetadata500 = ApiError
export type GetLibraryOverridesParams = { readonly "as"?: string }
export const GetLibraryOverridesParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type GetLibraryOverrides200 = OverridesAnswer
export const GetLibraryOverrides200 = OverridesAnswer
export type GetLibraryOverrides401 = ApiError
export const GetLibraryOverrides401 = ApiError
export type GetLibraryOverrides404 = ApiError
export const GetLibraryOverrides404 = ApiError
export type SetGameOverridesParams = { readonly "as"?: string }
export const SetGameOverridesParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type SetGameOverridesRequestJson = OverrideEntry
export const SetGameOverridesRequestJson = OverrideEntry
export type SetGameOverrides200 = OverrideEntry
export const SetGameOverrides200 = OverrideEntry
export type SetGameOverrides400 = ApiError
export const SetGameOverrides400 = ApiError
export type SetGameOverrides401 = ApiError
export const SetGameOverrides401 = ApiError
export type SetGameOverrides403 = ApiError
export const SetGameOverrides403 = ApiError
export type SetGameOverrides404 = ApiError
export const SetGameOverrides404 = ApiError
export type SetGameOverrides500 = ApiError
export const SetGameOverrides500 = ApiError
export type CreateOverrideSetParams = { readonly "as"?: string }
export const CreateOverrideSetParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type CreateOverrideSetRequestJson = GameOverrides
export const CreateOverrideSetRequestJson = GameOverrides
export type CreateOverrideSet201 = OverrideSet
export const CreateOverrideSet201 = OverrideSet
export type CreateOverrideSet400 = ApiError
export const CreateOverrideSet400 = ApiError
export type CreateOverrideSet401 = ApiError
export const CreateOverrideSet401 = ApiError
export type CreateOverrideSet404 = ApiError
export const CreateOverrideSet404 = ApiError
export type CreateOverrideSet409 = ApiError
export const CreateOverrideSet409 = ApiError
export type CreateOverrideSet500 = ApiError
export const CreateOverrideSet500 = ApiError
export type UpdateOverrideSetParams = { readonly "as"?: string }
export const UpdateOverrideSetParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type UpdateOverrideSetRequestJson = OverrideSetPatch
export const UpdateOverrideSetRequestJson = OverrideSetPatch
export type UpdateOverrideSet200 = OverrideSet
export const UpdateOverrideSet200 = OverrideSet
export type UpdateOverrideSet400 = ApiError
export const UpdateOverrideSet400 = ApiError
export type UpdateOverrideSet401 = ApiError
export const UpdateOverrideSet401 = ApiError
export type UpdateOverrideSet404 = ApiError
export const UpdateOverrideSet404 = ApiError
export type UpdateOverrideSet409 = ApiError
export const UpdateOverrideSet409 = ApiError
export type UpdateOverrideSet500 = ApiError
export const UpdateOverrideSet500 = ApiError
export type DeleteOverrideSetParams = { readonly "as"?: string }
export const DeleteOverrideSetParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type DeleteOverrideSet200 = OverrideUsers
export const DeleteOverrideSet200 = OverrideUsers
export type DeleteOverrideSet401 = ApiError
export const DeleteOverrideSet401 = ApiError
export type DeleteOverrideSet404 = ApiError
export const DeleteOverrideSet404 = ApiError
export type DeleteOverrideSet500 = ApiError
export const DeleteOverrideSet500 = ApiError
export type SetSourceOverridesParams = { readonly "as"?: string }
export const SetSourceOverridesParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type SetSourceOverridesRequestJson = OverrideEntry
export const SetSourceOverridesRequestJson = OverrideEntry
export type SetSourceOverrides200 = OverrideEntry
export const SetSourceOverrides200 = OverrideEntry
export type SetSourceOverrides400 = ApiError
export const SetSourceOverrides400 = ApiError
export type SetSourceOverrides401 = ApiError
export const SetSourceOverrides401 = ApiError
export type SetSourceOverrides403 = ApiError
export const SetSourceOverrides403 = ApiError
export type SetSourceOverrides404 = ApiError
export const SetSourceOverrides404 = ApiError
export type SetSourceOverrides500 = ApiError
export const SetSourceOverrides500 = ApiError
export type ListOwnTitles200 = ReadonlyArray<OwnTitle>
export const ListOwnTitles200 = Schema.Array(OwnTitle)
export type ListOwnTitles401 = ApiError
export const ListOwnTitles401 = ApiError
export type StoreOwnTitlesParams = { readonly "as": string }
export const StoreOwnTitlesParams = Schema.Struct({ "as": Schema.String })
export type StoreOwnTitlesRequestJson = ReadonlyArray<OwnTitle>
export const StoreOwnTitlesRequestJson = Schema.Array(OwnTitle)
export type StoreOwnTitles400 = ApiError
export const StoreOwnTitles400 = ApiError
export type StoreOwnTitles401 = ApiError
export const StoreOwnTitles401 = ApiError
export type StoreOwnTitles403 = ApiError
export const StoreOwnTitles403 = ApiError
export type StoreOwnTitles404 = ApiError
export const StoreOwnTitles404 = ApiError
export type StoreOwnTitles409 = ApiError
export const StoreOwnTitles409 = ApiError
export type StoreOwnTitles500 = ApiError
export const StoreOwnTitles500 = ApiError
export type GetLibraryPageParams = { readonly "limit"?: number, readonly "cursor"?: string, readonly "q"?: string, readonly "provider"?: string, readonly "platform"?: string, readonly "role"?: string, readonly "id"?: string, readonly "install"?: string, readonly "age"?: string, readonly "hidden"?: string, readonly "as"?: string }
export const GetLibraryPageParams = Schema.Struct({ "limit": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "cursor": Schema.optionalKey(Schema.String), "q": Schema.optionalKey(Schema.String), "provider": Schema.optionalKey(Schema.String), "platform": Schema.optionalKey(Schema.String), "role": Schema.optionalKey(Schema.String), "id": Schema.optionalKey(Schema.String), "install": Schema.optionalKey(Schema.String), "age": Schema.optionalKey(Schema.String), "hidden": Schema.optionalKey(Schema.String), "as": Schema.optionalKey(Schema.String) })
export type GetLibraryPage200 = LibraryPage
export const GetLibraryPage200 = LibraryPage
export type GetLibraryPage400 = ApiError
export const GetLibraryPage400 = ApiError
export type GetLibraryPage401 = ApiError
export const GetLibraryPage401 = ApiError
export type GetLibraryPage404 = ApiError
export const GetLibraryPage404 = ApiError
export type SetLibraryArtPickParams = { readonly "as"?: string }
export const SetLibraryArtPickParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type SetLibraryArtPickRequestJson = ArtPickInput
export const SetLibraryArtPickRequestJson = ArtPickInput
export type SetLibraryArtPick200 = Artwork
export const SetLibraryArtPick200 = Artwork
export type SetLibraryArtPick400 = ApiError
export const SetLibraryArtPick400 = ApiError
export type SetLibraryArtPick401 = ApiError
export const SetLibraryArtPick401 = ApiError
export type SetLibraryArtPick404 = ApiError
export const SetLibraryArtPick404 = ApiError
export type SetLibraryArtPick500 = ApiError
export const SetLibraryArtPick500 = ApiError
export type ReconcileProviderEntriesParams = { readonly "store"?: string }
export const ReconcileProviderEntriesParams = Schema.Struct({ "store": Schema.optionalKey(Schema.String) })
export type ReconcileProviderEntriesRequestJson = ReadonlyArray<ProviderEntryInput>
export const ReconcileProviderEntriesRequestJson = Schema.Array(ProviderEntryInput)
export type ReconcileProviderEntries200 = ReadonlyArray<CustomEntry>
export const ReconcileProviderEntries200 = Schema.Array(CustomEntry)
export type ReconcileProviderEntries400 = ApiError
export const ReconcileProviderEntries400 = ApiError
export type ReconcileProviderEntries401 = ApiError
export const ReconcileProviderEntries401 = ApiError
export type ReconcileProviderEntries409 = ApiError
export const ReconcileProviderEntries409 = ApiError
export type ReconcileProviderEntries500 = ApiError
export const ReconcileProviderEntries500 = ApiError
export type DeleteProviderEntries200 = ProviderRemoved
export const DeleteProviderEntries200 = ProviderRemoved
export type DeleteProviderEntries400 = ApiError
export const DeleteProviderEntries400 = ApiError
export type DeleteProviderEntries401 = ApiError
export const DeleteProviderEntries401 = ApiError
export type DeleteProviderEntries500 = ApiError
export const DeleteProviderEntries500 = ApiError
export type ReportProviderAccountsRequestJson = ProviderAccountsInput
export const ReportProviderAccountsRequestJson = ProviderAccountsInput
export type ReportProviderAccounts400 = ApiError
export const ReportProviderAccounts400 = ApiError
export type ReportProviderAccounts401 = ApiError
export const ReportProviderAccounts401 = ApiError
export type ReportProviderAccounts403 = ApiError
export const ReportProviderAccounts403 = ApiError
export type ReportProviderAccounts500 = ApiError
export const ReportProviderAccounts500 = ApiError
export type ReportProviderDownloadsRequestJson = DownloadsReport
export const ReportProviderDownloadsRequestJson = DownloadsReport
export type ReportProviderDownloads200 = DownloadsAccepted
export const ReportProviderDownloads200 = DownloadsAccepted
export type ReportProviderDownloads400 = ApiError
export const ReportProviderDownloads400 = ApiError
export type ReportProviderDownloads401 = ApiError
export const ReportProviderDownloads401 = ApiError
export type ReportProviderDownloads403 = ApiError
export const ReportProviderDownloads403 = ApiError
export type ReportProviderRunningRequestJson = ProviderRunningInput
export const ReportProviderRunningRequestJson = ProviderRunningInput
export type ReportProviderRunning200 = ProviderRunningAccepted
export const ReportProviderRunning200 = ProviderRunningAccepted
export type ReportProviderRunning400 = ApiError
export const ReportProviderRunning400 = ApiError
export type ReportProviderRunning401 = ApiError
export const ReportProviderRunning401 = ApiError
export type ReportProviderRunning403 = ApiError
export const ReportProviderRunning403 = ApiError
export type ListLibraryScannersParams = { readonly "as"?: string }
export const ListLibraryScannersParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type ListLibraryScanners200 = ReadonlyArray<ScannerInfo>
export const ListLibraryScanners200 = Schema.Array(ScannerInfo)
export type ListLibraryScanners401 = ApiError
export const ListLibraryScanners401 = ApiError
export type ListLibraryScanners404 = ApiError
export const ListLibraryScanners404 = ApiError
export type SetLibraryScannerParams = { readonly "as"?: string }
export const SetLibraryScannerParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type SetLibraryScannerRequestJson = ScannerToggle
export const SetLibraryScannerRequestJson = ScannerToggle
export type SetLibraryScanner200 = ReadonlyArray<ScannerInfo>
export const SetLibraryScanner200 = Schema.Array(ScannerInfo)
export type SetLibraryScanner401 = ApiError
export const SetLibraryScanner401 = ApiError
export type SetLibraryScanner403 = ApiError
export const SetLibraryScanner403 = ApiError
export type SetLibraryScanner404 = ApiError
export const SetLibraryScanner404 = ApiError
export type SetLibraryScanner500 = ApiError
export const SetLibraryScanner500 = ApiError
export type GetLocalSummary200 = LocalSummary
export const GetLocalSummary200 = LocalSummary
export type GetLocalSummary401 = ApiError
export const GetLocalSummary401 = ApiError
export type GetLocalSummary404 = ApiError
export const GetLocalSummary404 = ApiError
export type LogsGetParams = { readonly "after"?: number, readonly "limit"?: number }
export const LogsGetParams = Schema.Struct({ "after": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "limit": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) })
export type LogsGet200 = LogPage
export const LogsGet200 = LogPage
export type LogsGet401 = ApiError
export const LogsGet401 = ApiError
export type ListNativeClients200 = ReadonlyArray<NativeClient>
export const ListNativeClients200 = Schema.Array(NativeClient)
export type ListNativeClients401 = ApiError
export const ListNativeClients401 = ApiError
export type UnpairAllNativeClients200 = UnpairAllResult
export const UnpairAllNativeClients200 = UnpairAllResult
export type UnpairAllNativeClients401 = ApiError
export const UnpairAllNativeClients401 = ApiError
export type UnpairAllNativeClients500 = ApiError
export const UnpairAllNativeClients500 = ApiError
export type UnpairAllNativeClients503 = ApiError
export const UnpairAllNativeClients503 = ApiError
export type UnpairNativeClient401 = ApiError
export const UnpairNativeClient401 = ApiError
export type UnpairNativeClient404 = ApiError
export const UnpairNativeClient404 = ApiError
export type UnpairNativeClient503 = ApiError
export const UnpairNativeClient503 = ApiError
export type UpdateNativeClientAccessRequestJson = UpdateNativeAccess
export const UpdateNativeClientAccessRequestJson = UpdateNativeAccess
export type UpdateNativeClientAccess200 = NativeClient
export const UpdateNativeClientAccess200 = NativeClient
export type UpdateNativeClientAccess400 = ApiError
export const UpdateNativeClientAccess400 = ApiError
export type UpdateNativeClientAccess401 = ApiError
export const UpdateNativeClientAccess401 = ApiError
export type UpdateNativeClientAccess404 = ApiError
export const UpdateNativeClientAccess404 = ApiError
export type UpdateNativeClientAccess500 = ApiError
export const UpdateNativeClientAccess500 = ApiError
export type UpdateNativeClientAccess503 = ApiError
export const UpdateNativeClientAccess503 = ApiError
export type GetNativePairing200 = NativePairStatus
export const GetNativePairing200 = NativePairStatus
export type GetNativePairing401 = ApiError
export const GetNativePairing401 = ApiError
export type DisarmNativePairing401 = ApiError
export const DisarmNativePairing401 = ApiError
export type DisarmNativePairing503 = ApiError
export const DisarmNativePairing503 = ApiError
export type ArmNativePairingRequestJson = ArmNativePairing
export const ArmNativePairingRequestJson = ArmNativePairing
export type ArmNativePairing200 = NativePairStatus
export const ArmNativePairing200 = NativePairStatus
export type ArmNativePairing400 = ApiError
export const ArmNativePairing400 = ApiError
export type ArmNativePairing401 = ApiError
export const ArmNativePairing401 = ApiError
export type ArmNativePairing409 = ApiError
export const ArmNativePairing409 = ApiError
export type ArmNativePairing503 = ApiError
export const ArmNativePairing503 = ApiError
export type ListPendingDevices200 = ReadonlyArray<PendingDevice>
export const ListPendingDevices200 = Schema.Array(PendingDevice)
export type ListPendingDevices401 = ApiError
export const ListPendingDevices401 = ApiError
export type ApprovePendingDeviceRequestJson = ApprovePending
export const ApprovePendingDeviceRequestJson = ApprovePending
export type ApprovePendingDevice200 = NativeClient
export const ApprovePendingDevice200 = NativeClient
export type ApprovePendingDevice400 = ApiError
export const ApprovePendingDevice400 = ApiError
export type ApprovePendingDevice401 = ApiError
export const ApprovePendingDevice401 = ApiError
export type ApprovePendingDevice404 = ApiError
export const ApprovePendingDevice404 = ApiError
export type ApprovePendingDevice409 = ApiError
export const ApprovePendingDevice409 = ApiError
export type ApprovePendingDevice500 = ApiError
export const ApprovePendingDevice500 = ApiError
export type ApprovePendingDevice503 = ApiError
export const ApprovePendingDevice503 = ApiError
export type DenyPendingDevice401 = ApiError
export const DenyPendingDevice401 = ApiError
export type DenyPendingDevice404 = ApiError
export const DenyPendingDevice404 = ApiError
export type DenyPendingDevice503 = ApiError
export const DenyPendingDevice503 = ApiError
export type GetPairingStatus200 = PairingStatus
export const GetPairingStatus200 = PairingStatus
export type GetPairingStatus401 = ApiError
export const GetPairingStatus401 = ApiError
export type SubmitPairingPinRequestJson = SubmitPin
export const SubmitPairingPinRequestJson = SubmitPin
export type SubmitPairingPin400 = ApiError
export const SubmitPairingPin400 = ApiError
export type SubmitPairingPin401 = ApiError
export const SubmitPairingPin401 = ApiError
export type SubmitPairingPin409 = ApiError
export const SubmitPairingPin409 = ApiError
export type SubmitPairingPin415 = ApiError
export const SubmitPairingPin415 = ApiError
export type SubmitPairingPin422 = ApiError
export const SubmitPairingPin422 = ApiError
export type GetPluginAccess200 = ReadonlyArray<PluginAccessSnapshot>
export const GetPluginAccess200 = Schema.Array(PluginAccessSnapshot)
export type GetPluginAccess401 = ApiError
export const GetPluginAccess401 = ApiError
export type GetPluginAccess403 = ApiError
export const GetPluginAccess403 = ApiError
export type ChangePluginNetRequestJson = NetChange
export const ChangePluginNetRequestJson = NetChange
export type ChangePluginNet400 = ApiError
export const ChangePluginNet400 = ApiError
export type ChangePluginNet401 = ApiError
export const ChangePluginNet401 = ApiError
export type ChangePluginNet403 = ApiError
export const ChangePluginNet403 = ApiError
export type ChangePluginNet404 = ApiError
export const ChangePluginNet404 = ApiError
export type ChangePluginNet503 = ApiError
export const ChangePluginNet503 = ApiError
export type ReadPluginNetFileParams = { readonly "path": string, readonly "offset"?: number, readonly "length"?: number }
export const ReadPluginNetFileParams = Schema.Struct({ "path": Schema.String, "offset": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))), "length": Schema.optionalKey(Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) })
export type ReadPluginNetFile400 = ApiError
export const ReadPluginNetFile400 = ApiError
export type ReadPluginNetFile401 = ApiError
export const ReadPluginNetFile401 = ApiError
export type ReadPluginNetFile403 = ApiError
export const ReadPluginNetFile403 = ApiError
export type ReadPluginNetFile404 = ApiError
export const ReadPluginNetFile404 = ApiError
export type ReadPluginNetFile503 = ApiError
export const ReadPluginNetFile503 = ApiError
export type WritePluginNetFileParams = { readonly "path": string, readonly "offset": number }
export const WritePluginNetFileParams = Schema.Struct({ "path": Schema.String, "offset": Schema.Number.annotate({ "format": "int64" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" })) })
export type WritePluginNetFile200 = NetWritten
export const WritePluginNetFile200 = NetWritten
export type WritePluginNetFile400 = ApiError
export const WritePluginNetFile400 = ApiError
export type WritePluginNetFile401 = ApiError
export const WritePluginNetFile401 = ApiError
export type WritePluginNetFile403 = ApiError
export const WritePluginNetFile403 = ApiError
export type WritePluginNetFile404 = ApiError
export const WritePluginNetFile404 = ApiError
export type WritePluginNetFile409 = ApiError
export const WritePluginNetFile409 = ApiError
export type WritePluginNetFile413 = ApiError
export const WritePluginNetFile413 = ApiError
export type WritePluginNetFile503 = ApiError
export const WritePluginNetFile503 = ApiError
export type GetPluginNetTreeParams = { readonly "path": string, readonly "depth"?: number }
export const GetPluginNetTreeParams = Schema.Struct({ "path": Schema.String, "depth": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) })
export type GetPluginNetTree200 = NetTree
export const GetPluginNetTree200 = NetTree
export type GetPluginNetTree400 = ApiError
export const GetPluginNetTree400 = ApiError
export type GetPluginNetTree401 = ApiError
export const GetPluginNetTree401 = ApiError
export type GetPluginNetTree403 = ApiError
export const GetPluginNetTree403 = ApiError
export type GetPluginNetTree404 = ApiError
export const GetPluginNetTree404 = ApiError
export type GetPluginNetTree503 = ApiError
export const GetPluginNetTree503 = ApiError
export type GetPluginAccessRequests200 = PluginAccessSnapshot
export const GetPluginAccessRequests200 = PluginAccessSnapshot
export type GetPluginAccessRequests401 = ApiError
export const GetPluginAccessRequests401 = ApiError
export type GetPluginAccessRequests403 = ApiError
export const GetPluginAccessRequests403 = ApiError
export type RequestPluginAccessRequestJson = AccessRequest
export const RequestPluginAccessRequestJson = AccessRequest
export type RequestPluginAccess200 = ReadonlyArray<AccessPathOutcome>
export const RequestPluginAccess200 = Schema.Array(AccessPathOutcome)
export type RequestPluginAccess401 = ApiError
export const RequestPluginAccess401 = ApiError
export type RequestPluginAccess403 = ApiError
export const RequestPluginAccess403 = ApiError
export type RequestPluginAccess500 = ApiError
export const RequestPluginAccess500 = ApiError
export type DecidePluginAccessRequestJson = DecideRequest
export const DecidePluginAccessRequestJson = DecideRequest
export type DecidePluginAccess200 = PluginAccessSnapshot
export const DecidePluginAccess200 = PluginAccessSnapshot
export type DecidePluginAccess202 = PluginAccessSnapshot
export const DecidePluginAccess202 = PluginAccessSnapshot
export type DecidePluginAccess400 = ApiError
export const DecidePluginAccess400 = ApiError
export type DecidePluginAccess401 = ApiError
export const DecidePluginAccess401 = ApiError
export type DecidePluginAccess403 = ApiError
export const DecidePluginAccess403 = ApiError
export type DecidePluginAccess404 = ApiError
export const DecidePluginAccess404 = ApiError
export type DecidePluginAccess500 = ApiError
export const DecidePluginAccess500 = ApiError
export type DecidePluginAccess503 = ApiError
export const DecidePluginAccess503 = ApiError
export type ReleasePluginAccessRequestJson = ReleaseRequest
export const ReleasePluginAccessRequestJson = ReleaseRequest
export type ReleasePluginAccess200 = PluginAccessSnapshot
export const ReleasePluginAccess200 = PluginAccessSnapshot
export type ReleasePluginAccess202 = PluginAccessSnapshot
export const ReleasePluginAccess202 = PluginAccessSnapshot
export type ReleasePluginAccess400 = ApiError
export const ReleasePluginAccess400 = ApiError
export type ReleasePluginAccess401 = ApiError
export const ReleasePluginAccess401 = ApiError
export type ReleasePluginAccess403 = ApiError
export const ReleasePluginAccess403 = ApiError
export type ReleasePluginAccess500 = ApiError
export const ReleasePluginAccess500 = ApiError
export type ListPlugins200 = ReadonlyArray<PluginSummary>
export const ListPlugins200 = Schema.Array(PluginSummary)
export type ListPlugins401 = ApiError
export const ListPlugins401 = ApiError
export type IngestPluginLogsRequestJson = PluginLogBatch
export const IngestPluginLogsRequestJson = PluginLogBatch
export type IngestPluginLogs400 = ApiError
export const IngestPluginLogs400 = ApiError
export type IngestPluginLogs401 = ApiError
export const IngestPluginLogs401 = ApiError
export type RegisterPluginRequestJson = PluginRegistration
export const RegisterPluginRequestJson = PluginRegistration
export type RegisterPlugin400 = ApiError
export const RegisterPlugin400 = ApiError
export type RegisterPlugin401 = ApiError
export const RegisterPlugin401 = ApiError
export type DeregisterPlugin401 = ApiError
export const DeregisterPlugin401 = ApiError
export type GetPluginUiCredential200 = UiCredential
export const GetPluginUiCredential200 = UiCredential
export type GetPluginUiCredential401 = ApiError
export const GetPluginUiCredential401 = ApiError
export type GetPluginUiCredential404 = ApiError
export const GetPluginUiCredential404 = ApiError
export type AttachPluginUi400 = ApiError
export const AttachPluginUi400 = ApiError
export type AttachPluginUi401 = ApiError
export const AttachPluginUi401 = ApiError
export type AttachPluginUi403 = ApiError
export const AttachPluginUi403 = ApiError
export type ListProfiles200 = ReadonlyArray<ProfileAdmin>
export const ListProfiles200 = Schema.Array(ProfileAdmin)
export type ListProfiles401 = ApiError
export const ListProfiles401 = ApiError
export type ListProfiles404 = ApiError
export const ListProfiles404 = ApiError
export type CreateProfileRequestJson = ProfileCreate
export const CreateProfileRequestJson = ProfileCreate
export type CreateProfile201 = ProfileAdmin
export const CreateProfile201 = ProfileAdmin
export type CreateProfile400 = ApiError
export const CreateProfile400 = ApiError
export type CreateProfile401 = ApiError
export const CreateProfile401 = ApiError
export type CreateProfile409 = ApiError
export const CreateProfile409 = ApiError
export type CreateProfile422 = ApiError
export const CreateProfile422 = ApiError
export type CreateProfile429 = ApiError
export const CreateProfile429 = ApiError
export type CreateProfile503 = ApiError
export const CreateProfile503 = ApiError
export type SetDefaultProfileRequestJson = DefaultProfile
export const SetDefaultProfileRequestJson = DefaultProfile
export type SetDefaultProfile401 = ApiError
export const SetDefaultProfile401 = ApiError
export type SetDefaultProfile404 = ApiError
export const SetDefaultProfile404 = ApiError
export type GetSeatsDoctor200 = SeatsDoctor
export const GetSeatsDoctor200 = SeatsDoctor
export type GetSeatsDoctor401 = ApiError
export const GetSeatsDoctor401 = ApiError
export type GetSeatsDoctor409 = ApiError
export const GetSeatsDoctor409 = ApiError
export type GetSeatsDoctor503 = ApiError
export const GetSeatsDoctor503 = ApiError
export type SetDoorRequestJson = DoorChange
export const SetDoorRequestJson = DoorChange
export type SetDoor401 = ApiError
export const SetDoor401 = ApiError
export type SetDoor403 = ApiError
export const SetDoor403 = ApiError
export type SetDoor409 = ApiError
export const SetDoor409 = ApiError
export type SetDoor502 = ApiError
export const SetDoor502 = ApiError
export type SetDoor503 = ApiError
export const SetDoor503 = ApiError
export type EnumerateProfiles200 = ReadonlyArray<ProfilePublic>
export const EnumerateProfiles200 = Schema.Array(ProfilePublic)
export type EnumerateProfiles401 = ApiError
export const EnumerateProfiles401 = ApiError
export type EnumerateProfiles404 = ApiError
export const EnumerateProfiles404 = ApiError
export type ListDeskPads200 = DeskPads
export const ListDeskPads200 = DeskPads
export type ListDeskPads401 = ApiError
export const ListDeskPads401 = ApiError
export type ListDeskPads503 = ApiError
export const ListDeskPads503 = ApiError
export type SetDeskPadHolderRequestJson = DeskPadHolder
export const SetDeskPadHolderRequestJson = DeskPadHolder
export type SetDeskPadHolder200 = DeskPads
export const SetDeskPadHolder200 = DeskPads
export type SetDeskPadHolder400 = ApiError
export const SetDeskPadHolder400 = ApiError
export type SetDeskPadHolder401 = ApiError
export const SetDeskPadHolder401 = ApiError
export type SetDeskPadHolder404 = ApiError
export const SetDeskPadHolder404 = ApiError
export type SetDeskPadHolder409 = ApiError
export const SetDeskPadHolder409 = ApiError
export type SetDeskPadHolder503 = ApiError
export const SetDeskPadHolder503 = ApiError
export type SetDeskPadLabelRequestJson = DeskPadLabel
export const SetDeskPadLabelRequestJson = DeskPadLabel
export type SetDeskPadLabel200 = DeskPads
export const SetDeskPadLabel200 = DeskPads
export type SetDeskPadLabel400 = ApiError
export const SetDeskPadLabel400 = ApiError
export type SetDeskPadLabel401 = ApiError
export const SetDeskPadLabel401 = ApiError
export type SetDeskPadLabel409 = ApiError
export const SetDeskPadLabel409 = ApiError
export type SetDeskPadLabel500 = ApiError
export const SetDeskPadLabel500 = ApiError
export type SetDeskPadLabel503 = ApiError
export const SetDeskPadLabel503 = ApiError
export type GetSeating200 = Seating
export const GetSeating200 = Seating
export type GetSeating401 = ApiError
export const GetSeating401 = ApiError
export type GetSeating503 = ApiError
export const GetSeating503 = ApiError
export type SetSeatingRequestJson = SeatingChange
export const SetSeatingRequestJson = SeatingChange
export type SetSeating200 = Seating
export const SetSeating200 = Seating
export type SetSeating401 = ApiError
export const SetSeating401 = ApiError
export type SetSeating409 = ApiError
export const SetSeating409 = ApiError
export type SetSeating503 = ApiError
export const SetSeating503 = ApiError
export type WindowsAccounts200 = ReadonlyArray<string>
export const WindowsAccounts200 = Schema.Array(Schema.String)
export type WindowsAccounts401 = ApiError
export const WindowsAccounts401 = ApiError
export type UpdateProfileRequestJson = ProfileUpdate
export const UpdateProfileRequestJson = ProfileUpdate
export type UpdateProfile200 = ProfileAdmin
export const UpdateProfile200 = ProfileAdmin
export type UpdateProfile400 = ApiError
export const UpdateProfile400 = ApiError
export type UpdateProfile401 = ApiError
export const UpdateProfile401 = ApiError
export type UpdateProfile404 = ApiError
export const UpdateProfile404 = ApiError
export type UpdateProfile409 = ApiError
export const UpdateProfile409 = ApiError
export type UpdateProfile503 = ApiError
export const UpdateProfile503 = ApiError
export type DeleteProfileParams = { readonly "erase"?: boolean }
export const DeleteProfileParams = Schema.Struct({ "erase": Schema.optionalKey(Schema.Boolean) })
export type DeleteProfile401 = ApiError
export const DeleteProfile401 = ApiError
export type DeleteProfile404 = ApiError
export const DeleteProfile404 = ApiError
export type DeleteProfile409 = ApiError
export const DeleteProfile409 = ApiError
export type DeleteProfile503 = ApiError
export const DeleteProfile503 = ApiError
export type GetProfileAvatarParams = { readonly "If-None-Match"?: string }
export const GetProfileAvatarParams = Schema.Struct({ "If-None-Match": Schema.optionalKey(Schema.String) })
export type GetProfileAvatar401 = ApiError
export const GetProfileAvatar401 = ApiError
export type GetProfileAvatar404 = ApiError
export const GetProfileAvatar404 = ApiError
export type SetProfileAvatar400 = ApiError
export const SetProfileAvatar400 = ApiError
export type SetProfileAvatar401 = ApiError
export const SetProfileAvatar401 = ApiError
export type SetProfileAvatar404 = ApiError
export const SetProfileAvatar404 = ApiError
export type DeleteProfileAvatar401 = ApiError
export const DeleteProfileAvatar401 = ApiError
export type DeleteProfileAvatar404 = ApiError
export const DeleteProfileAvatar404 = ApiError
export type ListProfileDevices200 = ReadonlyArray<SignedInDevice>
export const ListProfileDevices200 = Schema.Array(SignedInDevice)
export type ListProfileDevices401 = ApiError
export const ListProfileDevices401 = ApiError
export type ListProfileDevices404 = ApiError
export const ListProfileDevices404 = ApiError
export type ListProfileDevices409 = ApiError
export const ListProfileDevices409 = ApiError
export type ListProfileDevices503 = ApiError
export const ListProfileDevices503 = ApiError
export type AddProfileDeviceRequestJson = ProfileDeviceAdd
export const AddProfileDeviceRequestJson = ProfileDeviceAdd
export type AddProfileDevice200 = ReadonlyArray<SignedInDevice>
export const AddProfileDevice200 = Schema.Array(SignedInDevice)
export type AddProfileDevice400 = ApiError
export const AddProfileDevice400 = ApiError
export type AddProfileDevice401 = ApiError
export const AddProfileDevice401 = ApiError
export type AddProfileDevice404 = ApiError
export const AddProfileDevice404 = ApiError
export type AddProfileDevice409 = ApiError
export const AddProfileDevice409 = ApiError
export type AddProfileDevice422 = ApiError
export const AddProfileDevice422 = ApiError
export type SignOutProfileDevices401 = ApiError
export const SignOutProfileDevices401 = ApiError
export type SignOutProfileDevices404 = ApiError
export const SignOutProfileDevices404 = ApiError
export type SignOutProfileDevices409 = ApiError
export const SignOutProfileDevices409 = ApiError
export type SignOutProfileDevices503 = ApiError
export const SignOutProfileDevices503 = ApiError
export type SignOutProfileDevice400 = ApiError
export const SignOutProfileDevice400 = ApiError
export type SignOutProfileDevice401 = ApiError
export const SignOutProfileDevice401 = ApiError
export type SignOutProfileDevice404 = ApiError
export const SignOutProfileDevice404 = ApiError
export type SignOutProfileDevice409 = ApiError
export const SignOutProfileDevice409 = ApiError
export type SignOutProfileDevice503 = ApiError
export const SignOutProfileDevice503 = ApiError
export type EndProfileSession200 = ProfileAdmin
export const EndProfileSession200 = ProfileAdmin
export type EndProfileSession401 = ApiError
export const EndProfileSession401 = ApiError
export type EndProfileSession404 = ApiError
export const EndProfileSession404 = ApiError
export type EndProfileSession409 = ApiError
export const EndProfileSession409 = ApiError
export type EndProfileSession503 = ApiError
export const EndProfileSession503 = ApiError
export type GetProfileLock200 = ProfileLock
export const GetProfileLock200 = ProfileLock
export type GetProfileLock401 = ApiError
export const GetProfileLock401 = ApiError
export type GetProfileLock404 = ApiError
export const GetProfileLock404 = ApiError
export type GetProfileLock409 = ApiError
export const GetProfileLock409 = ApiError
export type LockProfileRequestJson = LockProfile | null
export const LockProfileRequestJson = Schema.Union([LockProfile, Schema.Null], { mode: "oneOf" })
export type LockProfile200 = ProfileLock
export const LockProfile200 = ProfileLock
export type LockProfile400 = ApiError
export const LockProfile400 = ApiError
export type LockProfile401 = ApiError
export const LockProfile401 = ApiError
export type LockProfile404 = ApiError
export const LockProfile404 = ApiError
export type LockProfile409 = ApiError
export const LockProfile409 = ApiError
export type UnlockProfile200 = ProfileLock
export const UnlockProfile200 = ProfileLock
export type UnlockProfile401 = ApiError
export const UnlockProfile401 = ApiError
export type UnlockProfile404 = ApiError
export const UnlockProfile404 = ApiError
export type UnlockProfile409 = ApiError
export const UnlockProfile409 = ApiError
export type SetProfilePinRequestJson = ProfilePin
export const SetProfilePinRequestJson = ProfilePin
export type SetProfilePin200 = ProfileLock
export const SetProfilePin200 = ProfileLock
export type SetProfilePin400 = ApiError
export const SetProfilePin400 = ApiError
export type SetProfilePin401 = ApiError
export const SetProfilePin401 = ApiError
export type SetProfilePin404 = ApiError
export const SetProfilePin404 = ApiError
export type SetProfilePin409 = ApiError
export const SetProfilePin409 = ApiError
export type ClearProfilePin200 = ProfileLock
export const ClearProfilePin200 = ProfileLock
export type ClearProfilePin401 = ApiError
export const ClearProfilePin401 = ApiError
export type ClearProfilePin404 = ApiError
export const ClearProfilePin404 = ApiError
export type ClearProfilePin409 = ApiError
export const ClearProfilePin409 = ApiError
export type StartProfileSeat200 = ProfileAdmin
export const StartProfileSeat200 = ProfileAdmin
export type StartProfileSeat401 = ApiError
export const StartProfileSeat401 = ApiError
export type StartProfileSeat404 = ApiError
export const StartProfileSeat404 = ApiError
export type StartProfileSeat409 = ApiError
export const StartProfileSeat409 = ApiError
export type StopProfileSeat200 = ProfileAdmin
export const StopProfileSeat200 = ProfileAdmin
export type StopProfileSeat401 = ApiError
export const StopProfileSeat401 = ApiError
export type StopProfileSeat404 = ApiError
export const StopProfileSeat404 = ApiError
export type StopProfileSeat409 = ApiError
export const StopProfileSeat409 = ApiError
export type StopProfileSeat503 = ApiError
export const StopProfileSeat503 = ApiError
export type UnlockChallenge200 = UnlockChallenge
export const UnlockChallenge200 = UnlockChallenge
export type UnlockChallenge400 = ApiError
export const UnlockChallenge400 = ApiError
export type UnlockChallenge401 = ApiError
export const UnlockChallenge401 = ApiError
export type UnlockChallenge403 = ApiError
export const UnlockChallenge403 = ApiError
export type UnlockChallenge404 = ApiError
export const UnlockChallenge404 = ApiError
export type UnlockChallenge409 = ApiError
export const UnlockChallenge409 = ApiError
export type UnlockChallenge503 = ApiError
export const UnlockChallenge503 = ApiError
export type WakeProfile200 = ProfilePublic
export const WakeProfile200 = ProfilePublic
export type WakeProfile401 = ApiError
export const WakeProfile401 = ApiError
export type WakeProfile403 = ApiError
export const WakeProfile403 = ApiError
export type WakeProfile404 = ApiError
export const WakeProfile404 = ApiError
export type WakeProfile409 = ApiError
export const WakeProfile409 = ApiError
export type StopSessionParams = { readonly "reason"?: string | null, readonly "by"?: string | null }
export const StopSessionParams = Schema.Struct({ "reason": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])), "by": Schema.optionalKey(Schema.Union([Schema.String, Schema.Null])) })
export type StopSession401 = ApiError
export const StopSession401 = ApiError
export type RequestIdr401 = ApiError
export const RequestIdr401 = ApiError
export type RequestIdr409 = ApiError
export const RequestIdr409 = ApiError
export type GetRecentSessions200 = RecentSessions
export const GetRecentSessions200 = RecentSessions
export type GetRecentSessions401 = ApiError
export const GetRecentSessions401 = ApiError
export type GetSessionSettingsParams = { readonly "as"?: string }
export const GetSessionSettingsParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type GetSessionSettings200 = SessionSettingsState
export const GetSessionSettings200 = SessionSettingsState
export type GetSessionSettings401 = ApiError
export const GetSessionSettings401 = ApiError
export type GetSessionSettings404 = ApiError
export const GetSessionSettings404 = ApiError
export type GetSessionSettings409 = ApiError
export const GetSessionSettings409 = ApiError
export type SetSessionSettingsParams = { readonly "as"?: string }
export const SetSessionSettingsParams = Schema.Struct({ "as": Schema.optionalKey(Schema.String) })
export type SetSessionSettingsRequestJson = SessionSettings
export const SetSessionSettingsRequestJson = SessionSettings
export type SetSessionSettings200 = SessionSettingsState
export const SetSessionSettings200 = SessionSettingsState
export type SetSessionSettings400 = ApiError
export const SetSessionSettings400 = ApiError
export type SetSessionSettings401 = ApiError
export const SetSessionSettings401 = ApiError
export type SetSessionSettings403 = ApiError
export const SetSessionSettings403 = ApiError
export type SetSessionSettings404 = ApiError
export const SetSessionSettings404 = ApiError
export type SetSessionSettings409 = ApiError
export const SetSessionSettings409 = ApiError
export type SetSessionSettings500 = ApiError
export const SetSessionSettings500 = ApiError
export type ClearSessionSettingsParams = { readonly "as": string }
export const ClearSessionSettingsParams = Schema.Struct({ "as": Schema.String })
export type ClearSessionSettings200 = SessionSettingsState
export const ClearSessionSettings200 = SessionSettingsState
export type ClearSessionSettings400 = ApiError
export const ClearSessionSettings400 = ApiError
export type ClearSessionSettings401 = ApiError
export const ClearSessionSettings401 = ApiError
export type ClearSessionSettings403 = ApiError
export const ClearSessionSettings403 = ApiError
export type ClearSessionSettings404 = ApiError
export const ClearSessionSettings404 = ApiError
export type ClearSessionSettings409 = ApiError
export const ClearSessionSettings409 = ApiError
export type ClearSessionSettings500 = ApiError
export const ClearSessionSettings500 = ApiError
export type StopOneSession401 = ApiError
export const StopOneSession401 = ApiError
export type StopOneSession404 = ApiError
export const StopOneSession404 = ApiError
export type SetSessionAccessRequestJson = SessionAccessRequest
export const SetSessionAccessRequestJson = SessionAccessRequest
export type SetSessionAccess200 = SessionAccess
export const SetSessionAccess200 = SessionAccess
export type SetSessionAccess400 = ApiError
export const SetSessionAccess400 = ApiError
export type SetSessionAccess401 = ApiError
export const SetSessionAccess401 = ApiError
export type SetSessionAccess404 = ApiError
export const SetSessionAccess404 = ApiError
export type SetSessionAudioRequestJson = SessionAudioRequest
export const SetSessionAudioRequestJson = SessionAudioRequest
export type SetSessionAudio401 = ApiError
export const SetSessionAudio401 = ApiError
export type SetSessionAudio404 = ApiError
export const SetSessionAudio404 = ApiError
export type RequestSessionIdr401 = ApiError
export const RequestSessionIdr401 = ApiError
export type RequestSessionIdr404 = ApiError
export const RequestSessionIdr404 = ApiError
export type StreamSessionPads200Sse = PadFrame
export const StreamSessionPads200Sse = PadFrame
export type StreamSessionPads401 = ApiError
export const StreamSessionPads401 = ApiError
export type StreamSessionPads404 = ApiError
export const StreamSessionPads404 = ApiError
export type StreamSessionPads503 = ApiError
export const StreamSessionPads503 = ApiError
export type SetSessionPlayerRequestJson = SessionPlayerRequest
export const SetSessionPlayerRequestJson = SessionPlayerRequest
export type SetSessionPlayer200 = SessionPlayer
export const SetSessionPlayer200 = SessionPlayer
export type SetSessionPlayer400 = ApiError
export const SetSessionPlayer400 = ApiError
export type SetSessionPlayer401 = ApiError
export const SetSessionPlayer401 = ApiError
export type SetSessionPlayer404 = ApiError
export const SetSessionPlayer404 = ApiError
export type StatsCaptureLiveParams = { readonly "tail"?: number }
export const StatsCaptureLiveParams = Schema.Struct({ "tail": Schema.optionalKey(Schema.Number.annotate({ "format": "int32" }).check(Schema.isInt().annotate({ "expected": "an integer" })).check(Schema.isGreaterThanOrEqualTo(0).annotate({ "expected": "a value greater than or equal to 0" }))) })
export type StatsCaptureLive200 = Capture
export const StatsCaptureLive200 = Capture
export type StatsCaptureLive401 = ApiError
export const StatsCaptureLive401 = ApiError
export type StatsCaptureLive404 = ApiError
export const StatsCaptureLive404 = ApiError
export type StatsCaptureStart200 = StatsStatus
export const StatsCaptureStart200 = StatsStatus
export type StatsCaptureStart401 = ApiError
export const StatsCaptureStart401 = ApiError
export type StatsCaptureStatus200 = StatsStatus
export const StatsCaptureStatus200 = StatsStatus
export type StatsCaptureStatus401 = ApiError
export const StatsCaptureStatus401 = ApiError
export type StatsCaptureStop200 = CaptureMeta
export const StatsCaptureStop200 = CaptureMeta
export type StatsCaptureStop401 = ApiError
export const StatsCaptureStop401 = ApiError
export type StatsCaptureStop500 = ApiError
export const StatsCaptureStop500 = ApiError
export type StatsRecordingsList200 = ReadonlyArray<CaptureMeta>
export const StatsRecordingsList200 = Schema.Array(CaptureMeta)
export type StatsRecordingsList401 = ApiError
export const StatsRecordingsList401 = ApiError
export type StatsRecordingGet200 = Capture
export const StatsRecordingGet200 = Capture
export type StatsRecordingGet401 = ApiError
export const StatsRecordingGet401 = ApiError
export type StatsRecordingGet404 = ApiError
export const StatsRecordingGet404 = ApiError
export type StatsRecordingGet500 = ApiError
export const StatsRecordingGet500 = ApiError
export type StatsRecordingDelete401 = ApiError
export const StatsRecordingDelete401 = ApiError
export type StatsRecordingDelete404 = ApiError
export const StatsRecordingDelete404 = ApiError
export type StatsRecordingDelete500 = ApiError
export const StatsRecordingDelete500 = ApiError
export type GetStatus200 = RuntimeStatus
export const GetStatus200 = RuntimeStatus
export type GetStatus401 = ApiError
export const GetStatus401 = ApiError
export type ListSteamEntries200 = SteamEntryList
export const ListSteamEntries200 = SteamEntryList
export type ListSteamEntries401 = ApiError
export const ListSteamEntries401 = ApiError
export type SetSteamEntriesRequestJson = SteamEntries
export const SetSteamEntriesRequestJson = SteamEntries
export type SetSteamEntries400 = ApiError
export const SetSteamEntries400 = ApiError
export type SetSteamEntries401 = ApiError
export const SetSteamEntries401 = ApiError
export type SetSteamEntries500 = ApiError
export const SetSteamEntries500 = ApiError
export type GetPluginCatalog200 = CatalogResponse
export const GetPluginCatalog200 = CatalogResponse
export type GetPluginCatalog401 = ApiError
export const GetPluginCatalog401 = ApiError
export type GetPluginCatalog403 = ApiError
export const GetPluginCatalog403 = ApiError
export type InstallPluginRequestJson = InstallRequest
export const InstallPluginRequestJson = InstallRequest
export type InstallPlugin202 = JobRef
export const InstallPlugin202 = JobRef
export type InstallPlugin400 = ApiError
export const InstallPlugin400 = ApiError
export type InstallPlugin401 = ApiError
export const InstallPlugin401 = ApiError
export type InstallPlugin403 = ApiError
export const InstallPlugin403 = ApiError
export type InstallPlugin409 = ApiError
export const InstallPlugin409 = ApiError
export type ListInstalledPlugins200 = ReadonlyArray<InstalledView>
export const ListInstalledPlugins200 = Schema.Array(InstalledView)
export type ListInstalledPlugins401 = ApiError
export const ListInstalledPlugins401 = ApiError
export type ListInstalledPlugins403 = ApiError
export const ListInstalledPlugins403 = ApiError
export type ListPluginJobs200 = ReadonlyArray<Job>
export const ListPluginJobs200 = Schema.Array(Job)
export type ListPluginJobs401 = ApiError
export const ListPluginJobs401 = ApiError
export type ListPluginJobs403 = ApiError
export const ListPluginJobs403 = ApiError
export type GetPluginJob200 = Job
export const GetPluginJob200 = Job
export type GetPluginJob401 = ApiError
export const GetPluginJob401 = ApiError
export type GetPluginJob403 = ApiError
export const GetPluginJob403 = ApiError
export type GetPluginJob404 = ApiError
export const GetPluginJob404 = ApiError
export type RefreshPluginCatalog200 = CatalogResponse
export const RefreshPluginCatalog200 = CatalogResponse
export type RefreshPluginCatalog401 = ApiError
export const RefreshPluginCatalog401 = ApiError
export type RefreshPluginCatalog403 = ApiError
export const RefreshPluginCatalog403 = ApiError
export type GetPluginRuntime200 = RuntimeView
export const GetPluginRuntime200 = RuntimeView
export type GetPluginRuntime401 = ApiError
export const GetPluginRuntime401 = ApiError
export type GetPluginRuntime403 = ApiError
export const GetPluginRuntime403 = ApiError
export type SetPluginRuntimeRequestJson = RuntimeRequest
export const SetPluginRuntimeRequestJson = RuntimeRequest
export type SetPluginRuntime200 = RuntimeView
export const SetPluginRuntime200 = RuntimeView
export type SetPluginRuntime400 = ApiError
export const SetPluginRuntime400 = ApiError
export type SetPluginRuntime401 = ApiError
export const SetPluginRuntime401 = ApiError
export type SetPluginRuntime403 = ApiError
export const SetPluginRuntime403 = ApiError
export type ListPluginSources200 = ReadonlyArray<SourceView>
export const ListPluginSources200 = Schema.Array(SourceView)
export type ListPluginSources401 = ApiError
export const ListPluginSources401 = ApiError
export type ListPluginSources403 = ApiError
export const ListPluginSources403 = ApiError
export type PutPluginSourceRequestJson = SourceInput
export const PutPluginSourceRequestJson = SourceInput
export type PutPluginSource400 = ApiError
export const PutPluginSource400 = ApiError
export type PutPluginSource401 = ApiError
export const PutPluginSource401 = ApiError
export type PutPluginSource403 = ApiError
export const PutPluginSource403 = ApiError
export type DeletePluginSource401 = ApiError
export const DeletePluginSource401 = ApiError
export type DeletePluginSource403 = ApiError
export const DeletePluginSource403 = ApiError
export type UninstallPluginRequestJson = UninstallRequest
export const UninstallPluginRequestJson = UninstallRequest
export type UninstallPlugin202 = JobRef
export const UninstallPlugin202 = JobRef
export type UninstallPlugin400 = ApiError
export const UninstallPlugin400 = ApiError
export type UninstallPlugin401 = ApiError
export const UninstallPlugin401 = ApiError
export type UninstallPlugin403 = ApiError
export const UninstallPlugin403 = ApiError
export type UninstallPlugin409 = ApiError
export const UninstallPlugin409 = ApiError
export type ApplyUpdateRequestJson = ApplyRequest
export const ApplyUpdateRequestJson = ApplyRequest
export type ApplyUpdate202 = UpdateStatus
export const ApplyUpdate202 = UpdateStatus
export type ApplyUpdate401 = ApiError
export const ApplyUpdate401 = ApiError
export type ApplyUpdate409 = ApiError
export const ApplyUpdate409 = ApiError
export type ForceUpdateCheck200 = UpdateStatus
export const ForceUpdateCheck200 = UpdateStatus
export type ForceUpdateCheck401 = ApiError
export const ForceUpdateCheck401 = ApiError
export type ForceUpdateCheck409 = ApiError
export const ForceUpdateCheck409 = ApiError
export type ForceUpdateCheck429 = ApiError
export const ForceUpdateCheck429 = ApiError
export type GetUpdateStatus200 = UpdateStatus
export const GetUpdateStatus200 = UpdateStatus
export type GetUpdateStatus401 = ApiError
export const GetUpdateStatus401 = ApiError
export type GetWebTransport200 = WebTransportInfo
export const GetWebTransport200 = WebTransportInfo
export type GetWebTransport404 = ApiError
export const GetWebTransport404 = ApiError

export interface OperationConfig {
  /**
   * Whether or not the response should be included in the value returned from
   * an operation.
   *
   * If set to `true`, a tuple of `[A, HttpClientResponse]` will be returned,
   * where `A` is the success type of the operation.
   *
   * If set to `false`, only the success type of the operation will be returned.
   */
  readonly includeResponse?: boolean | undefined
}

/**
 * A utility type which optionally includes the response in the return result
 * of an operation based upon the value of the `includeResponse` configuration
 * option.
 */
export type WithOptionalResponse<A, Config extends OperationConfig | undefined> = Config extends {
  readonly includeResponse: true
} ? [A, HttpClientResponse.HttpClientResponse]
  : Config extends { readonly includeResponse?: false | undefined } | undefined ? A
  : A | [A, HttpClientResponse.HttpClientResponse]

export const make = (
  httpClient: HttpClient.HttpClient,
  options: {
    readonly transformClient?: ((client: HttpClient.HttpClient) => Effect.Effect<HttpClient.HttpClient>) | undefined
  } = {}
): Punktfunk => {
  const unexpectedStatus = (response: HttpClientResponse.HttpClientResponse) =>
    Effect.flatMap(
      Effect.orElseSucceed(response.json, () => "Unexpected status code"),
      (description) =>
        Effect.fail(
          new HttpClientError.HttpClientError({
            reason: new HttpClientError.StatusCodeError({
              request: response.request,
              response,
              description: typeof description === "string" ? description : JSON.stringify(description),
            }),
          }),
        ),
    )
  const withResponse = <Config extends OperationConfig>(config: Config | undefined) => (
    f: (response: HttpClientResponse.HttpClientResponse) => Effect.Effect<any, any>,
  ): (request: HttpClientRequest.HttpClientRequest) => Effect.Effect<any, any> => {
    const withOptionalResponse = (
      config?.includeResponse
        ? (response: HttpClientResponse.HttpClientResponse) => Effect.map(f(response), (a) => [a, response])
        : (response: HttpClientResponse.HttpClientResponse) => f(response)
    ) as any
    return options?.transformClient
      ? (request) =>
          Effect.flatMap(
            Effect.flatMap(options.transformClient!(httpClient), (client) => client.execute(request)),
            withOptionalResponse
          )
      : (request) => Effect.flatMap(httpClient.execute(request), withOptionalResponse)
  }
  const __encodePathParam = encodeURIComponent
  const __makePathRequest = (
    method: (url: string) => HttpClientRequest.HttpClientRequest,
    parameters: ReadonlyArray<string>,
    getPath: () => string,
  ) => Effect.suspend(() => {
    const fail = (description: string, cause?: unknown) => Effect.fail(
      new HttpClientError.HttpClientError({
        reason: new HttpClientError.InvalidUrlError({
          request: method(""),
          cause,
          description,
        }),
      }),
    )
    if (parameters.some((value) => value === "" || /^(?:\.|%2e){1,2}$/i.test(value))) {
      return fail("Path parameters must be non-empty and cannot be dot segments")
    }
    let path: string
    try {
      path = getPath()
    } catch (cause) {
      return fail("Failed to encode path parameter", cause)
    }
    if (path.split("/").some((segment) => /^(?:\.|%2e){1,2}$/i.test(segment))) {
      return fail("Request paths cannot contain dot segments")
    }
    return Effect.succeed(method(path))
  })
  const executeStreamRequest = (request: HttpClientRequest.HttpClientRequest) =>
    Effect.suspend(() =>
      options.transformClient
        ? Effect.flatMap(options.transformClient(httpClient), (client) => HttpClient.filterStatusOk(client).execute(request))
        : HttpClient.filterStatusOk(httpClient).execute(request)
    )
  const sseRequest = <
     Type,
     DecodingServices
    >(
      schema: Schema.ConstraintDecoder<Type, DecodingServices>
    ) =>
    (
      request: HttpClientRequest.HttpClientRequest
    ): Stream.Stream<
      { readonly event: string; readonly id: string | undefined; readonly data: Type },
      HttpClientError.HttpClientError | SchemaError | Sse.Retry | Sse.SseError,
      DecodingServices
    > =>
      executeStreamRequest(request).pipe(
        Effect.map((response) => response.stream),
        Stream.unwrap,
        Stream.decodeText(),
        Stream.pipeThroughChannel(Sse.decodeDataSchema(schema))
      )
  const decodeBinary = (response: HttpClientResponse.HttpClientResponse) =>
    Effect.map(response.arrayBuffer, (buffer) => new Uint8Array(buffer))
  const binaryRequest = (request: HttpClientRequest.HttpClientRequest): Stream.Stream<Uint8Array, HttpClientError.HttpClientError> =>
    executeStreamRequest(request).pipe(
      Effect.map((response) => response.stream),
      Stream.unwrap
    )
  const decodeSuccess =
    <Schema extends Schema.Constraint>(schema: Schema) =>
    (response: HttpClientResponse.HttpClientResponse) =>
      HttpClientResponse.schemaBodyJson(schema)(response)
  const decodeError =
    <const Tag extends string, Schema extends Schema.Constraint>(tag: Tag, schema: Schema) =>
    (response: HttpClientResponse.HttpClientResponse) =>
      Effect.flatMap(
        HttpClientResponse.schemaBodyJson(schema)(response),
        (cause) => Effect.fail(PunktfunkError(tag, cause, response)),
      )
  return {
    httpClient,
    "listActions": (options: Parameters<Punktfunk["listActions"]>[0]) => HttpClientRequest.get("/api/v1/actions").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListActions200),
      "401": decodeError("ListActions401", ListActions401),
      orElse: unexpectedStatus
    }))
    ),
    "invokeAction": (id, options: Parameters<Punktfunk["invokeAction"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/actions/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "200": decodeSuccess(InvokeAction200),
      "401": decodeError("InvokeAction401", InvokeAction401),
      "403": decodeError("InvokeAction403", InvokeAction403),
      "404": decodeError("InvokeAction404", InvokeAction404),
      "409": decodeError("InvokeAction409", InvokeAction409),
      "500": decodeError("InvokeAction500", InvokeAction500),
      "501": decodeError("InvokeAction501", InvokeAction501),
      "202": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "postDeviceChallenge": (options: Parameters<Punktfunk["postDeviceChallenge"]>[0]) => HttpClientRequest.post("/api/v1/auth/device/challenge").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(PostDeviceChallenge200),
      orElse: unexpectedStatus
    }))
    ),
    "postDeviceToken": (options: Parameters<Punktfunk["postDeviceToken"]>[0]) => HttpClientRequest.post("/api/v1/auth/device/token").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(PostDeviceToken200),
      "401": decodeError("PostDeviceToken401", PostDeviceToken401),
      orElse: unexpectedStatus
    }))
    ),
    "getPersonProfile": (options: Parameters<Punktfunk["getPersonProfile"]>[0]) => HttpClientRequest.get("/api/v1/auth/person/profile").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPersonProfile200),
      "401": decodeError("GetPersonProfile401", GetPersonProfile401),
      "404": decodeError("GetPersonProfile404", GetPersonProfile404),
      orElse: unexpectedStatus
    }))
    ),
    "getPersonAvatar": (options: Parameters<Punktfunk["getPersonAvatar"]>[0]) => HttpClientRequest.get("/api/v1/auth/person/profile/avatar").pipe(
      HttpClientRequest.setHeaders({ "If-None-Match": options?.params?.["If-None-Match"] ?? undefined }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "200": decodeBinary,
      "401": decodeError("GetPersonAvatar401", GetPersonAvatar401),
      "404": decodeError("GetPersonAvatar404", GetPersonAvatar404),
      "304": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "getPersonAvatarStream": (options) => HttpClientRequest.get("/api/v1/auth/person/profile/avatar").pipe(
      HttpClientRequest.setHeaders({ "If-None-Match": options?.params?.["If-None-Match"] ?? undefined }),
      binaryRequest
    ),
    "openPersonSession": (options: Parameters<Punktfunk["openPersonSession"]>[0]) => HttpClientRequest.post("/api/v1/auth/person/session").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(OpenPersonSession200),
      "401": decodeError("OpenPersonSession401", OpenPersonSession401),
      "429": decodeError("OpenPersonSession429", OpenPersonSession429),
      orElse: unexpectedStatus
    }))
    ),
    "closePersonSession": (options: Parameters<Punktfunk["closePersonSession"]>[0]) => HttpClientRequest.delete("/api/v1/auth/person/session").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("ClosePersonSession401", ClosePersonSession401),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "verifyPersonSession": (options: Parameters<Punktfunk["verifyPersonSession"]>[0]) => HttpClientRequest.post("/api/v1/auth/person/verify").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(VerifyPersonSession200),
      "401": decodeError("VerifyPersonSession401", VerifyPersonSession401),
      "404": decodeError("VerifyPersonSession404", VerifyPersonSession404),
      orElse: unexpectedStatus
    }))
    ),
    "clientLogsList": (options: Parameters<Punktfunk["clientLogsList"]>[0]) => HttpClientRequest.get("/api/v1/client-logs").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ClientLogsList200),
      "401": decodeError("ClientLogsList401", ClientLogsList401),
      orElse: unexpectedStatus
    }))
    ),
    "clientLogsUpload": (options: Parameters<Punktfunk["clientLogsUpload"]>[0]) => HttpClientRequest.post("/api/v1/client-logs").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ClientLogsUpload201),
      "400": decodeError("ClientLogsUpload400", ClientLogsUpload400),
      "403": decodeError("ClientLogsUpload403", ClientLogsUpload403),
      "413": decodeError("ClientLogsUpload413", ClientLogsUpload413),
      "422": decodeError("ClientLogsUpload422", ClientLogsUpload422),
      "500": decodeError("ClientLogsUpload500", ClientLogsUpload500),
      orElse: unexpectedStatus
    }))
    ),
    "clientLogsGet": (id, options: Parameters<Punktfunk["clientLogsGet"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/client-logs/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("ClientLogsGet401", ClientLogsGet401),
      "404": decodeError("ClientLogsGet404", ClientLogsGet404),
      "500": decodeError("ClientLogsGet500", ClientLogsGet500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "clientLogsDelete": (id, options: Parameters<Punktfunk["clientLogsDelete"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/client-logs/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("ClientLogsDelete401", ClientLogsDelete401),
      "404": decodeError("ClientLogsDelete404", ClientLogsDelete404),
      "500": decodeError("ClientLogsDelete500", ClientLogsDelete500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listPairedClients": (options: Parameters<Punktfunk["listPairedClients"]>[0]) => HttpClientRequest.get("/api/v1/clients").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListPairedClients200),
      "401": decodeError("ListPairedClients401", ListPairedClients401),
      orElse: unexpectedStatus
    }))
    ),
    "unpairAllClients": (options: Parameters<Punktfunk["unpairAllClients"]>[0]) => HttpClientRequest.delete("/api/v1/clients").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UnpairAllClients200),
      "401": decodeError("UnpairAllClients401", UnpairAllClients401),
      orElse: unexpectedStatus
    }))
    ),
    "unpairClient": (fingerprint, options: Parameters<Punktfunk["unpairClient"]>[1]) => __makePathRequest(HttpClientRequest.delete, [fingerprint], () => "/api/v1/clients/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "400": decodeError("UnpairClient400", UnpairClient400),
      "401": decodeError("UnpairClient401", UnpairClient401),
      "404": decodeError("UnpairClient404", UnpairClient404),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "renameClient": (fingerprint, options: Parameters<Punktfunk["renameClient"]>[1]) => __makePathRequest(HttpClientRequest.patch, [fingerprint], () => "/api/v1/clients/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(RenameClient200),
      "400": decodeError("RenameClient400", RenameClient400),
      "401": decodeError("RenameClient401", RenameClient401),
      "404": decodeError("RenameClient404", RenameClient404),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listCompositors": (options: Parameters<Punktfunk["listCompositors"]>[0]) => HttpClientRequest.get("/api/v1/compositors").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListCompositors200),
      "401": decodeError("ListCompositors401", ListCompositors401),
      orElse: unexpectedStatus
    }))
    ),
    "getDiagnostics": (options: Parameters<Punktfunk["getDiagnostics"]>[0]) => HttpClientRequest.get("/api/v1/diagnostics").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetDiagnostics200),
      "401": decodeError("GetDiagnostics401", GetDiagnostics401),
      orElse: unexpectedStatus
    }))
    ),
    "exportDiagnostics": (options: Parameters<Punktfunk["exportDiagnostics"]>[0]) => HttpClientRequest.get("/api/v1/diagnostics/export").pipe(
      HttpClientRequest.setUrlParams({ "session": options?.params?.["session"] as any, "seat": options?.params?.["seat"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeBinary,
      "401": decodeError("ExportDiagnostics401", ExportDiagnostics401),
      "404": decodeError("ExportDiagnostics404", ExportDiagnostics404),
      "409": decodeError("ExportDiagnostics409", ExportDiagnostics409),
      "500": decodeError("ExportDiagnostics500", ExportDiagnostics500),
      "502": decodeError("ExportDiagnostics502", ExportDiagnostics502),
      orElse: unexpectedStatus
    }))
    ),
    "exportDiagnosticsStream": (options) => HttpClientRequest.get("/api/v1/diagnostics/export").pipe(
      HttpClientRequest.setUrlParams({ "session": options?.params?.["session"] as any, "seat": options?.params?.["seat"] as any }),
      binaryRequest
    ),
    "refreshDiagnostics": (options: Parameters<Punktfunk["refreshDiagnostics"]>[0]) => HttpClientRequest.post("/api/v1/diagnostics/refresh").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(RefreshDiagnostics200),
      "401": decodeError("RefreshDiagnostics401", RefreshDiagnostics401),
      orElse: unexpectedStatus
    }))
    ),
    "getDisplayClient": (fingerprint, options: Parameters<Punktfunk["getDisplayClient"]>[1]) => __makePathRequest(HttpClientRequest.get, [fingerprint], () => "/api/v1/display/clients/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetDisplayClient200),
      "401": decodeError("GetDisplayClient401", GetDisplayClient401),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setDisplayClient": (fingerprint, options: Parameters<Punktfunk["setDisplayClient"]>[1]) => __makePathRequest(HttpClientRequest.put, [fingerprint], () => "/api/v1/display/clients/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "200": decodeSuccess(SetDisplayClient200),
      "400": decodeError("SetDisplayClient400", SetDisplayClient400),
      "401": decodeError("SetDisplayClient401", SetDisplayClient401),
      "403": decodeError("SetDisplayClient403", SetDisplayClient403),
      "422": decodeError("SetDisplayClient422", SetDisplayClient422),
      "500": decodeError("SetDisplayClient500", SetDisplayClient500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteDisplayClient": (fingerprint, options: Parameters<Punktfunk["deleteDisplayClient"]>[1]) => __makePathRequest(HttpClientRequest.delete, [fingerprint], () => "/api/v1/display/clients/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(DeleteDisplayClient200),
      "401": decodeError("DeleteDisplayClient401", DeleteDisplayClient401),
      "500": decodeError("DeleteDisplayClient500", DeleteDisplayClient500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setDisplayLayout": (options: Parameters<Punktfunk["setDisplayLayout"]>[0]) => HttpClientRequest.put("/api/v1/display/layout").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetDisplayLayout200),
      "401": decodeError("SetDisplayLayout401", SetDisplayLayout401),
      "500": decodeError("SetDisplayLayout500", SetDisplayLayout500),
      orElse: unexpectedStatus
    }))
    ),
    "getDisplayMonitors": (options: Parameters<Punktfunk["getDisplayMonitors"]>[0]) => HttpClientRequest.get("/api/v1/display/monitors").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetDisplayMonitors200),
      "401": decodeError("GetDisplayMonitors401", GetDisplayMonitors401),
      orElse: unexpectedStatus
    }))
    ),
    "listCustomPresets": (options: Parameters<Punktfunk["listCustomPresets"]>[0]) => HttpClientRequest.get("/api/v1/display/presets").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListCustomPresets200),
      "401": decodeError("ListCustomPresets401", ListCustomPresets401),
      orElse: unexpectedStatus
    }))
    ),
    "createCustomPreset": (options: Parameters<Punktfunk["createCustomPreset"]>[0]) => HttpClientRequest.post("/api/v1/display/presets").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(CreateCustomPreset201),
      "400": decodeError("CreateCustomPreset400", CreateCustomPreset400),
      "401": decodeError("CreateCustomPreset401", CreateCustomPreset401),
      "500": decodeError("CreateCustomPreset500", CreateCustomPreset500),
      orElse: unexpectedStatus
    }))
    ),
    "updateCustomPreset": (id, options: Parameters<Punktfunk["updateCustomPreset"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/display/presets/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UpdateCustomPreset200),
      "400": decodeError("UpdateCustomPreset400", UpdateCustomPreset400),
      "401": decodeError("UpdateCustomPreset401", UpdateCustomPreset401),
      "404": decodeError("UpdateCustomPreset404", UpdateCustomPreset404),
      "500": decodeError("UpdateCustomPreset500", UpdateCustomPreset500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteCustomPreset": (id, options: Parameters<Punktfunk["deleteCustomPreset"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/display/presets/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DeleteCustomPreset401", DeleteCustomPreset401),
      "404": decodeError("DeleteCustomPreset404", DeleteCustomPreset404),
      "500": decodeError("DeleteCustomPreset500", DeleteCustomPreset500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "releaseDisplay": (options: Parameters<Punktfunk["releaseDisplay"]>[0]) => HttpClientRequest.post("/api/v1/display/release").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ReleaseDisplay200),
      "401": decodeError("ReleaseDisplay401", ReleaseDisplay401),
      orElse: unexpectedStatus
    }))
    ),
    "getDisplaySettings": (options: Parameters<Punktfunk["getDisplaySettings"]>[0]) => HttpClientRequest.get("/api/v1/display/settings").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetDisplaySettings200),
      "401": decodeError("GetDisplaySettings401", GetDisplaySettings401),
      orElse: unexpectedStatus
    }))
    ),
    "setDisplaySettings": (options: Parameters<Punktfunk["setDisplaySettings"]>[0]) => HttpClientRequest.put("/api/v1/display/settings").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetDisplaySettings200),
      "400": decodeError("SetDisplaySettings400", SetDisplaySettings400),
      "401": decodeError("SetDisplaySettings401", SetDisplaySettings401),
      "500": decodeError("SetDisplaySettings500", SetDisplaySettings500),
      orElse: unexpectedStatus
    }))
    ),
    "getDisplayState": (options: Parameters<Punktfunk["getDisplayState"]>[0]) => HttpClientRequest.get("/api/v1/display/state").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetDisplayState200),
      "401": decodeError("GetDisplayState401", GetDisplayState401),
      orElse: unexpectedStatus
    }))
    ),
    "getDisplayTargets": (options: Parameters<Punktfunk["getDisplayTargets"]>[0]) => HttpClientRequest.get("/api/v1/display/targets").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetDisplayTargets200),
      "401": decodeError("GetDisplayTargets401", GetDisplayTargets401),
      orElse: unexpectedStatus
    }))
    ),
    "getDownloads": (options: Parameters<Punktfunk["getDownloads"]>[0]) => HttpClientRequest.get("/api/v1/downloads").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetDownloads200),
      "401": decodeError("GetDownloads401", GetDownloads401),
      orElse: unexpectedStatus
    }))
    ),
    "getEmulators": (options: Parameters<Punktfunk["getEmulators"]>[0]) => HttpClientRequest.get("/api/v1/emulators").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetEmulators200),
      "401": decodeError("GetEmulators401", GetEmulators401),
      "500": decodeError("GetEmulators500", GetEmulators500),
      orElse: unexpectedStatus
    }))
    ),
    "getEmulatorRegistry": (options: Parameters<Punktfunk["getEmulatorRegistry"]>[0]) => HttpClientRequest.get("/api/v1/emulators/catalog").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetEmulatorRegistry200),
      "401": decodeError("GetEmulatorRegistry401", GetEmulatorRegistry401),
      "500": decodeError("GetEmulatorRegistry500", GetEmulatorRegistry500),
      orElse: unexpectedStatus
    }))
    ),
    "adoptEmulator": (id, options: Parameters<Punktfunk["adoptEmulator"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/adopt").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(AdoptEmulator200),
      "400": decodeError("AdoptEmulator400", AdoptEmulator400),
      "401": decodeError("AdoptEmulator401", AdoptEmulator401),
      "403": decodeError("AdoptEmulator403", AdoptEmulator403),
      "404": decodeError("AdoptEmulator404", AdoptEmulator404),
      "409": decodeError("AdoptEmulator409", AdoptEmulator409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "installEmulatorContent": (id, options: Parameters<Punktfunk["installEmulatorContent"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/content").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(InstallEmulatorContent200),
      "400": decodeError("InstallEmulatorContent400", InstallEmulatorContent400),
      "401": decodeError("InstallEmulatorContent401", InstallEmulatorContent401),
      "403": decodeError("InstallEmulatorContent403", InstallEmulatorContent403),
      "404": decodeError("InstallEmulatorContent404", InstallEmulatorContent404),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getEmulatorFirmware": (id, options: Parameters<Punktfunk["getEmulatorFirmware"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/firmware").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "platform": options.params["platform"] as any, "profile": options.params["profile"] as any }),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetEmulatorFirmware200),
      "400": decodeError("GetEmulatorFirmware400", GetEmulatorFirmware400),
      "401": decodeError("GetEmulatorFirmware401", GetEmulatorFirmware401),
      "404": decodeError("GetEmulatorFirmware404", GetEmulatorFirmware404),
      "409": decodeError("GetEmulatorFirmware409", GetEmulatorFirmware409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "installEmulator": (id, options: Parameters<Punktfunk["installEmulator"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/install").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "200": decodeSuccess(InstallEmulator200),
      "400": decodeError("InstallEmulator400", InstallEmulator400),
      "401": decodeError("InstallEmulator401", InstallEmulator401),
      "403": decodeError("InstallEmulator403", InstallEmulator403),
      "404": decodeError("InstallEmulator404", InstallEmulator404),
      "409": decodeError("InstallEmulator409", InstallEmulator409),
      "500": decodeError("InstallEmulator500", InstallEmulator500),
      "502": decodeError("InstallEmulator502", InstallEmulator502),
      "202": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "prepareEmulator": (id, options: Parameters<Punktfunk["prepareEmulator"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/prepare").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(PrepareEmulator200),
      "400": decodeError("PrepareEmulator400", PrepareEmulator400),
      "401": decodeError("PrepareEmulator401", PrepareEmulator401),
      "403": decodeError("PrepareEmulator403", PrepareEmulator403),
      "404": decodeError("PrepareEmulator404", PrepareEmulator404),
      "500": decodeError("PrepareEmulator500", PrepareEmulator500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "removeEmulator": (id, options: Parameters<Punktfunk["removeEmulator"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/remove").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "401": decodeError("RemoveEmulator401", RemoveEmulator401),
      "403": decodeError("RemoveEmulator403", RemoveEmulator403),
      "404": decodeError("RemoveEmulator404", RemoveEmulator404),
      "409": decodeError("RemoveEmulator409", RemoveEmulator409),
      "500": decodeError("RemoveEmulator500", RemoveEmulator500),
      "202": () => Effect.void,
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getEmulatorSaves": (id, options: Parameters<Punktfunk["getEmulatorSaves"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/saves").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "platform": options.params["platform"] as any, "game": options.params["game"] as any, "profile": options.params["profile"] as any }),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetEmulatorSaves200),
      "400": decodeError("GetEmulatorSaves400", GetEmulatorSaves400),
      "401": decodeError("GetEmulatorSaves401", GetEmulatorSaves401),
      "403": decodeError("GetEmulatorSaves403", GetEmulatorSaves403),
      "404": decodeError("GetEmulatorSaves404", GetEmulatorSaves404),
      "409": decodeError("GetEmulatorSaves409", GetEmulatorSaves409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "exportEmulatorSaves": (id, options: Parameters<Punktfunk["exportEmulatorSaves"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/saves/export").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "profile": options.params?.["profile"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ExportEmulatorSaves200),
      "400": decodeError("ExportEmulatorSaves400", ExportEmulatorSaves400),
      "401": decodeError("ExportEmulatorSaves401", ExportEmulatorSaves401),
      "403": decodeError("ExportEmulatorSaves403", ExportEmulatorSaves403),
      "404": decodeError("ExportEmulatorSaves404", ExportEmulatorSaves404),
      "409": decodeError("ExportEmulatorSaves409", ExportEmulatorSaves409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "importEmulatorSaves": (id, options: Parameters<Punktfunk["importEmulatorSaves"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/emulators/" + __encodePathParam(id) + "/saves/import").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "profile": options.params?.["profile"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ImportEmulatorSaves200),
      "400": decodeError("ImportEmulatorSaves400", ImportEmulatorSaves400),
      "401": decodeError("ImportEmulatorSaves401", ImportEmulatorSaves401),
      "403": decodeError("ImportEmulatorSaves403", ImportEmulatorSaves403),
      "404": decodeError("ImportEmulatorSaves404", ImportEmulatorSaves404),
      "409": decodeError("ImportEmulatorSaves409", ImportEmulatorSaves409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "streamEvents": (options: Parameters<Punktfunk["streamEvents"]>[0]) => HttpClientRequest.get("/api/v1/events").pipe(
      HttpClientRequest.setUrlParams({ "since": options?.params?.["since"] as any, "kinds": options?.params?.["kinds"] as any }),
      HttpClientRequest.setHeaders({ "Last-Event-ID": options?.params?.["Last-Event-ID"] ?? undefined }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("StreamEvents401", StreamEvents401),
      "503": decodeError("StreamEvents503", StreamEvents503),
      orElse: unexpectedStatus
    }))
    ),
    "streamEventsSse": (options) => HttpClientRequest.get("/api/v1/events").pipe(
      HttpClientRequest.setUrlParams({ "since": options?.params?.["since"] as any, "kinds": options?.params?.["kinds"] as any }),
      HttpClientRequest.setHeaders({ "Last-Event-ID": options?.params?.["Last-Event-ID"] ?? undefined }),
      sseRequest(StreamEvents200Sse)
    ),
    "relayEvent": (options: Parameters<Punktfunk["relayEvent"]>[0]) => HttpClientRequest.post("/api/v1/events/relay").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("RelayEvent400", RelayEvent400),
      "401": decodeError("RelayEvent401", RelayEvent401),
      "202": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "endGame": (options: Parameters<Punktfunk["endGame"]>[0]) => HttpClientRequest.post("/api/v1/game/end").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(EndGame200),
      "401": decodeError("EndGame401", EndGame401),
      "403": decodeError("EndGame403", EndGame403),
      "409": decodeError("EndGame409", EndGame409),
      orElse: unexpectedStatus
    }))
    ),
    "handOffGame": (options: Parameters<Punktfunk["handOffGame"]>[0]) => HttpClientRequest.post("/api/v1/game/handoff").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(HandOffGame200),
      "401": decodeError("HandOffGame401", HandOffGame401),
      "404": decodeError("HandOffGame404", HandOffGame404),
      "409": decodeError("HandOffGame409", HandOffGame409),
      orElse: unexpectedStatus
    }))
    ),
    "reportHandoff": (token, options: Parameters<Punktfunk["reportHandoff"]>[1]) => __makePathRequest(HttpClientRequest.post, [token], () => "/api/v1/game/handoff/" + __encodePathParam(token) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "401": decodeError("ReportHandoff401", ReportHandoff401),
      "404": decodeError("ReportHandoff404", ReportHandoff404),
      "409": decodeError("ReportHandoff409", ReportHandoff409),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "releaseGameHold": (token, options: Parameters<Punktfunk["releaseGameHold"]>[1]) => __makePathRequest(HttpClientRequest.post, [token], () => "/api/v1/game/holds/" + __encodePathParam(token) + "/release").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("ReleaseGameHold401", ReleaseGameHold401),
      "404": decodeError("ReleaseGameHold404", ReleaseGameHold404),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "launchGame": (options: Parameters<Punktfunk["launchGame"]>[0]) => HttpClientRequest.post("/api/v1/game/launch").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "200": decodeSuccess(LaunchGame200),
      "202": decodeSuccess(LaunchGame202),
      "401": decodeError("LaunchGame401", LaunchGame401),
      "403": decodeError("LaunchGame403", LaunchGame403),
      "404": decodeError("LaunchGame404", LaunchGame404),
      "409": decodeError("LaunchGame409", LaunchGame409),
      orElse: unexpectedStatus
    }))
    ),
    "listGpus": (options: Parameters<Punktfunk["listGpus"]>[0]) => HttpClientRequest.get("/api/v1/gpus").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListGpus200),
      "401": decodeError("ListGpus401", ListGpus401),
      orElse: unexpectedStatus
    }))
    ),
    "setGpuPreference": (options: Parameters<Punktfunk["setGpuPreference"]>[0]) => HttpClientRequest.put("/api/v1/gpus/preference").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetGpuPreference200),
      "400": decodeError("SetGpuPreference400", SetGpuPreference400),
      "401": decodeError("SetGpuPreference401", SetGpuPreference401),
      "409": decodeError("SetGpuPreference409", SetGpuPreference409),
      "500": decodeError("SetGpuPreference500", SetGpuPreference500),
      orElse: unexpectedStatus
    }))
    ),
    "getHealth": (options: Parameters<Punktfunk["getHealth"]>[0]) => HttpClientRequest.get("/api/v1/health").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetHealth200),
      orElse: unexpectedStatus
    }))
    ),
    "getHooks": (options: Parameters<Punktfunk["getHooks"]>[0]) => HttpClientRequest.get("/api/v1/hooks").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetHooks200),
      "401": decodeError("GetHooks401", GetHooks401),
      orElse: unexpectedStatus
    }))
    ),
    "setHooks": (options: Parameters<Punktfunk["setHooks"]>[0]) => HttpClientRequest.put("/api/v1/hooks").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetHooks200),
      "400": decodeError("SetHooks400", SetHooks400),
      "401": decodeError("SetHooks401", SetHooks401),
      "403": decodeError("SetHooks403", SetHooks403),
      "500": decodeError("SetHooks500", SetHooks500),
      orElse: unexpectedStatus
    }))
    ),
    "getHostInfo": (options: Parameters<Punktfunk["getHostInfo"]>[0]) => HttpClientRequest.get("/api/v1/host").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetHostInfo200),
      "401": decodeError("GetHostInfo401", GetHostInfo401),
      orElse: unexpectedStatus
    }))
    ),
    "getPlayingApps": (options: Parameters<Punktfunk["getPlayingApps"]>[0]) => HttpClientRequest.get("/api/v1/host/audio/apps").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPlayingApps200),
      "401": decodeError("GetPlayingApps401", GetPlayingApps401),
      orElse: unexpectedStatus
    }))
    ),
    "getHostSettings": (options: Parameters<Punktfunk["getHostSettings"]>[0]) => HttpClientRequest.get("/api/v1/host/settings").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetHostSettings200),
      "401": decodeError("GetHostSettings401", GetHostSettings401),
      orElse: unexpectedStatus
    }))
    ),
    "patchHostSettings": (options: Parameters<Punktfunk["patchHostSettings"]>[0]) => HttpClientRequest.patch("/api/v1/host/settings").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(PatchHostSettings200),
      "400": decodeError("PatchHostSettings400", PatchHostSettings400),
      "401": decodeError("PatchHostSettings401", PatchHostSettings401),
      "500": decodeError("PatchHostSettings500", PatchHostSettings500),
      orElse: unexpectedStatus
    }))
    ),
    "getHostTheme": (options: Parameters<Punktfunk["getHostTheme"]>[0]) => HttpClientRequest.get("/api/v1/host/theme").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetHostTheme200),
      "401": decodeError("GetHostTheme401", GetHostTheme401),
      orElse: unexpectedStatus
    }))
    ),
    "listInvites": (options: Parameters<Punktfunk["listInvites"]>[0]) => HttpClientRequest.get("/api/v1/invites").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListInvites200),
      "401": decodeError("ListInvites401", ListInvites401),
      "503": decodeError("ListInvites503", ListInvites503),
      orElse: unexpectedStatus
    }))
    ),
    "createInvite": (options: Parameters<Punktfunk["createInvite"]>[0]) => HttpClientRequest.post("/api/v1/invites").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(CreateInvite201),
      "400": decodeError("CreateInvite400", CreateInvite400),
      "401": decodeError("CreateInvite401", CreateInvite401),
      "409": decodeError("CreateInvite409", CreateInvite409),
      "500": decodeError("CreateInvite500", CreateInvite500),
      "503": decodeError("CreateInvite503", CreateInvite503),
      orElse: unexpectedStatus
    }))
    ),
    "openInvitePath": (options: Parameters<Punktfunk["openInvitePath"]>[0]) => HttpClientRequest.post("/api/v1/invites/path").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(OpenInvitePath200),
      "400": decodeError("OpenInvitePath400", OpenInvitePath400),
      "401": decodeError("OpenInvitePath401", OpenInvitePath401),
      "409": decodeError("OpenInvitePath409", OpenInvitePath409),
      "503": decodeError("OpenInvitePath503", OpenInvitePath503),
      "504": decodeError("OpenInvitePath504", OpenInvitePath504),
      orElse: unexpectedStatus
    }))
    ),
    "closeInvite": (id, options: Parameters<Punktfunk["closeInvite"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/invites/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("CloseInvite401", CloseInvite401),
      "404": decodeError("CloseInvite404", CloseInvite404),
      "500": decodeError("CloseInvite500", CloseInvite500),
      "503": decodeError("CloseInvite503", CloseInvite503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "approveInviteKnock": (id, knock, options: Parameters<Punktfunk["approveInviteKnock"]>[2]) => __makePathRequest(HttpClientRequest.post, [id, knock], () => "/api/v1/invites/" + __encodePathParam(id) + "/knocks/" + __encodePathParam(knock) + "/approve").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("ApproveInviteKnock401", ApproveInviteKnock401),
      "404": decodeError("ApproveInviteKnock404", ApproveInviteKnock404),
      "409": decodeError("ApproveInviteKnock409", ApproveInviteKnock409),
      "503": decodeError("ApproveInviteKnock503", ApproveInviteKnock503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "denyInviteKnock": (id, knock, options: Parameters<Punktfunk["denyInviteKnock"]>[2]) => __makePathRequest(HttpClientRequest.post, [id, knock], () => "/api/v1/invites/" + __encodePathParam(id) + "/knocks/" + __encodePathParam(knock) + "/deny").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DenyInviteKnock401", DenyInviteKnock401),
      "404": decodeError("DenyInviteKnock404", DenyInviteKnock404),
      "500": decodeError("DenyInviteKnock500", DenyInviteKnock500),
      "503": decodeError("DenyInviteKnock503", DenyInviteKnock503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getLibrary": (options: Parameters<Punktfunk["getLibrary"]>[0]) => HttpClientRequest.get("/api/v1/library").pipe(
      HttpClientRequest.setUrlParams({ "provider": options?.params?.["provider"] as any, "platform": options?.params?.["platform"] as any, "as": options?.params?.["as"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetLibrary200),
      "401": decodeError("GetLibrary401", GetLibrary401),
      "404": decodeError("GetLibrary404", GetLibrary404),
      orElse: unexpectedStatus
    }))
    ),
    "getLibraryAccounts": (options: Parameters<Punktfunk["getLibraryAccounts"]>[0]) => HttpClientRequest.get("/api/v1/library/accounts").pipe(
      HttpClientRequest.setUrlParams({ "as": options?.params?.["as"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetLibraryAccounts200),
      "401": decodeError("GetLibraryAccounts401", GetLibraryAccounts401),
      "404": decodeError("GetLibraryAccounts404", GetLibraryAccounts404),
      orElse: unexpectedStatus
    }))
    ),
    "chooseLibraryAccounts": (source, options: Parameters<Punktfunk["chooseLibraryAccounts"]>[1]) => __makePathRequest(HttpClientRequest.put, [source], () => "/api/v1/library/accounts/" + __encodePathParam(source) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ChooseLibraryAccounts200),
      "401": decodeError("ChooseLibraryAccounts401", ChooseLibraryAccounts401),
      "404": decodeError("ChooseLibraryAccounts404", ChooseLibraryAccounts404),
      "409": decodeError("ChooseLibraryAccounts409", ChooseLibraryAccounts409),
      "500": decodeError("ChooseLibraryAccounts500", ChooseLibraryAccounts500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getAgeLimit": (options: Parameters<Punktfunk["getAgeLimit"]>[0]) => HttpClientRequest.get("/api/v1/library/age-limit").pipe(
      HttpClientRequest.setUrlParams({ "as": options.params["as"] as any }),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetAgeLimit200),
      "401": decodeError("GetAgeLimit401", GetAgeLimit401),
      "404": decodeError("GetAgeLimit404", GetAgeLimit404),
      "409": decodeError("GetAgeLimit409", GetAgeLimit409),
      orElse: unexpectedStatus
    }))
    ),
    "setAgeLimit": (options: Parameters<Punktfunk["setAgeLimit"]>[0]) => HttpClientRequest.put("/api/v1/library/age-limit").pipe(
      HttpClientRequest.setUrlParams({ "as": options.params["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetAgeLimit200),
      "400": decodeError("SetAgeLimit400", SetAgeLimit400),
      "401": decodeError("SetAgeLimit401", SetAgeLimit401),
      "404": decodeError("SetAgeLimit404", SetAgeLimit404),
      "409": decodeError("SetAgeLimit409", SetAgeLimit409),
      "500": decodeError("SetAgeLimit500", SetAgeLimit500),
      orElse: unexpectedStatus
    }))
    ),
    "setAgeAllowed": (id, options: Parameters<Punktfunk["setAgeAllowed"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/library/allowed/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetAgeAllowed200),
      "400": decodeError("SetAgeAllowed400", SetAgeAllowed400),
      "401": decodeError("SetAgeAllowed401", SetAgeAllowed401),
      "404": decodeError("SetAgeAllowed404", SetAgeAllowed404),
      "409": decodeError("SetAgeAllowed409", SetAgeAllowed409),
      "500": decodeError("SetAgeAllowed500", SetAgeAllowed500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getLibraryArt": (id, kind, options: Parameters<Punktfunk["getLibraryArt"]>[2]) => __makePathRequest(HttpClientRequest.get, [id, kind], () => "/api/v1/library/art/" + __encodePathParam(id) + "/" + __encodePathParam(kind) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options?.params?.["as"] as any, "v": options?.params?.["v"] as any }),
      HttpClientRequest.setHeaders({ "If-None-Match": options?.params?.["If-None-Match"] ?? undefined }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "200": decodeBinary,
      "401": decodeError("GetLibraryArt401", GetLibraryArt401),
      "404": decodeError("GetLibraryArt404", GetLibraryArt404),
      "304": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getLibraryArtStream": (id, kind, options) => Stream.unwrap(__makePathRequest(HttpClientRequest.get, [id, kind], () => "/api/v1/library/art/" + __encodePathParam(id) + "/" + __encodePathParam(kind) + "").pipe(
    Effect.map((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options?.params?.["as"] as any, "v": options?.params?.["v"] as any }),
      HttpClientRequest.setHeaders({ "If-None-Match": options?.params?.["If-None-Match"] ?? undefined }),
      binaryRequest
    ))
  )),
    "streamLibraryChanges": (options: Parameters<Punktfunk["streamLibraryChanges"]>[0]) => HttpClientRequest.get("/api/v1/library/changes").pipe(
      HttpClientRequest.setUrlParams({ "since": options?.params?.["since"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("StreamLibraryChanges401", StreamLibraryChanges401),
      "403": decodeError("StreamLibraryChanges403", StreamLibraryChanges403),
      "503": decodeError("StreamLibraryChanges503", StreamLibraryChanges503),
      orElse: unexpectedStatus
    }))
    ),
    "streamLibraryChangesSse": (options) => HttpClientRequest.get("/api/v1/library/changes").pipe(
      HttpClientRequest.setUrlParams({ "since": options?.params?.["since"] as any }),
      sseRequest(StreamLibraryChanges200Sse)
    ),
    "createCustomGame": (options: Parameters<Punktfunk["createCustomGame"]>[0]) => HttpClientRequest.post("/api/v1/library/custom").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(CreateCustomGame201),
      "400": decodeError("CreateCustomGame400", CreateCustomGame400),
      "401": decodeError("CreateCustomGame401", CreateCustomGame401),
      "403": decodeError("CreateCustomGame403", CreateCustomGame403),
      "500": decodeError("CreateCustomGame500", CreateCustomGame500),
      orElse: unexpectedStatus
    }))
    ),
    "getCustomGame": (id, options: Parameters<Punktfunk["getCustomGame"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/library/custom/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetCustomGame200),
      "401": decodeError("GetCustomGame401", GetCustomGame401),
      "404": decodeError("GetCustomGame404", GetCustomGame404),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "updateCustomGame": (id, options: Parameters<Punktfunk["updateCustomGame"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/library/custom/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UpdateCustomGame200),
      "400": decodeError("UpdateCustomGame400", UpdateCustomGame400),
      "401": decodeError("UpdateCustomGame401", UpdateCustomGame401),
      "403": decodeError("UpdateCustomGame403", UpdateCustomGame403),
      "404": decodeError("UpdateCustomGame404", UpdateCustomGame404),
      "409": decodeError("UpdateCustomGame409", UpdateCustomGame409),
      "500": decodeError("UpdateCustomGame500", UpdateCustomGame500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteCustomGame": (id, options: Parameters<Punktfunk["deleteCustomGame"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/library/custom/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DeleteCustomGame401", DeleteCustomGame401),
      "403": decodeError("DeleteCustomGame403", DeleteCustomGame403),
      "404": decodeError("DeleteCustomGame404", DeleteCustomGame404),
      "409": decodeError("DeleteCustomGame409", DeleteCustomGame409),
      "500": decodeError("DeleteCustomGame500", DeleteCustomGame500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setLibraryEntryHidden": (id, options: Parameters<Punktfunk["setLibraryEntryHidden"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/library/hidden/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetLibraryEntryHidden200),
      "400": decodeError("SetLibraryEntryHidden400", SetLibraryEntryHidden400),
      "401": decodeError("SetLibraryEntryHidden401", SetLibraryEntryHidden401),
      "403": decodeError("SetLibraryEntryHidden403", SetLibraryEntryHidden403),
      "404": decodeError("SetLibraryEntryHidden404", SetLibraryEntryHidden404),
      "500": decodeError("SetLibraryEntryHidden500", SetLibraryEntryHidden500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "installLibraryEntry": (id, options: Parameters<Punktfunk["installLibraryEntry"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/library/install/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(InstallLibraryEntry202),
      "401": decodeError("InstallLibraryEntry401", InstallLibraryEntry401),
      "403": decodeError("InstallLibraryEntry403", InstallLibraryEntry403),
      "404": decodeError("InstallLibraryEntry404", InstallLibraryEntry404),
      "409": decodeError("InstallLibraryEntry409", InstallLibraryEntry409),
      "502": decodeError("InstallLibraryEntry502", InstallLibraryEntry502),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "uninstallLibraryEntry": (id, options: Parameters<Punktfunk["uninstallLibraryEntry"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/library/install/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("UninstallLibraryEntry401", UninstallLibraryEntry401),
      "403": decodeError("UninstallLibraryEntry403", UninstallLibraryEntry403),
      "404": decodeError("UninstallLibraryEntry404", UninstallLibraryEntry404),
      "409": decodeError("UninstallLibraryEntry409", UninstallLibraryEntry409),
      "502": decodeError("UninstallLibraryEntry502", UninstallLibraryEntry502),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "cancelLibraryInstall": (id, options: Parameters<Punktfunk["cancelLibraryInstall"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/library/install/" + __encodePathParam(id) + "/cancel").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("CancelLibraryInstall401", CancelLibraryInstall401),
      "404": decodeError("CancelLibraryInstall404", CancelLibraryInstall404),
      "409": decodeError("CancelLibraryInstall409", CancelLibraryInstall409),
      "502": decodeError("CancelLibraryInstall502", CancelLibraryInstall502),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "pauseLibraryInstall": (id, options: Parameters<Punktfunk["pauseLibraryInstall"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/library/install/" + __encodePathParam(id) + "/pause").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("PauseLibraryInstall401", PauseLibraryInstall401),
      "403": decodeError("PauseLibraryInstall403", PauseLibraryInstall403),
      "404": decodeError("PauseLibraryInstall404", PauseLibraryInstall404),
      "409": decodeError("PauseLibraryInstall409", PauseLibraryInstall409),
      "502": decodeError("PauseLibraryInstall502", PauseLibraryInstall502),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listLibraryMetadata": (options: Parameters<Punktfunk["listLibraryMetadata"]>[0]) => HttpClientRequest.get("/api/v1/library/metadata").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListLibraryMetadata200),
      "401": decodeError("ListLibraryMetadata401", ListLibraryMetadata401),
      orElse: unexpectedStatus
    }))
    ),
    "setLibraryMetadata": (options: Parameters<Punktfunk["setLibraryMetadata"]>[0]) => HttpClientRequest.put("/api/v1/library/metadata").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetLibraryMetadata200),
      "401": decodeError("SetLibraryMetadata401", SetLibraryMetadata401),
      "500": decodeError("SetLibraryMetadata500", SetLibraryMetadata500),
      orElse: unexpectedStatus
    }))
    ),
    "putLibraryMetadata": (source, options: Parameters<Punktfunk["putLibraryMetadata"]>[1]) => __makePathRequest(HttpClientRequest.put, [source], () => "/api/v1/library/metadata/" + __encodePathParam(source) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(PutLibraryMetadata200),
      "400": decodeError("PutLibraryMetadata400", PutLibraryMetadata400),
      "401": decodeError("PutLibraryMetadata401", PutLibraryMetadata401),
      "403": decodeError("PutLibraryMetadata403", PutLibraryMetadata403),
      "500": decodeError("PutLibraryMetadata500", PutLibraryMetadata500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteLibraryMetadata": (source, options: Parameters<Punktfunk["deleteLibraryMetadata"]>[1]) => __makePathRequest(HttpClientRequest.delete, [source], () => "/api/v1/library/metadata/" + __encodePathParam(source) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(DeleteLibraryMetadata200),
      "400": decodeError("DeleteLibraryMetadata400", DeleteLibraryMetadata400),
      "401": decodeError("DeleteLibraryMetadata401", DeleteLibraryMetadata401),
      "403": decodeError("DeleteLibraryMetadata403", DeleteLibraryMetadata403),
      "500": decodeError("DeleteLibraryMetadata500", DeleteLibraryMetadata500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getLibraryOverrides": (options: Parameters<Punktfunk["getLibraryOverrides"]>[0]) => HttpClientRequest.get("/api/v1/library/overrides").pipe(
      HttpClientRequest.setUrlParams({ "as": options?.params?.["as"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetLibraryOverrides200),
      "401": decodeError("GetLibraryOverrides401", GetLibraryOverrides401),
      "404": decodeError("GetLibraryOverrides404", GetLibraryOverrides404),
      orElse: unexpectedStatus
    }))
    ),
    "setGameOverrides": (id, options: Parameters<Punktfunk["setGameOverrides"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/library/overrides/games/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetGameOverrides200),
      "400": decodeError("SetGameOverrides400", SetGameOverrides400),
      "401": decodeError("SetGameOverrides401", SetGameOverrides401),
      "403": decodeError("SetGameOverrides403", SetGameOverrides403),
      "404": decodeError("SetGameOverrides404", SetGameOverrides404),
      "500": decodeError("SetGameOverrides500", SetGameOverrides500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "createOverrideSet": (options: Parameters<Punktfunk["createOverrideSet"]>[0]) => HttpClientRequest.post("/api/v1/library/overrides/sets").pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(CreateOverrideSet201),
      "400": decodeError("CreateOverrideSet400", CreateOverrideSet400),
      "401": decodeError("CreateOverrideSet401", CreateOverrideSet401),
      "404": decodeError("CreateOverrideSet404", CreateOverrideSet404),
      "409": decodeError("CreateOverrideSet409", CreateOverrideSet409),
      "500": decodeError("CreateOverrideSet500", CreateOverrideSet500),
      orElse: unexpectedStatus
    }))
    ),
    "updateOverrideSet": (id, options: Parameters<Punktfunk["updateOverrideSet"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/library/overrides/sets/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UpdateOverrideSet200),
      "400": decodeError("UpdateOverrideSet400", UpdateOverrideSet400),
      "401": decodeError("UpdateOverrideSet401", UpdateOverrideSet401),
      "404": decodeError("UpdateOverrideSet404", UpdateOverrideSet404),
      "409": decodeError("UpdateOverrideSet409", UpdateOverrideSet409),
      "500": decodeError("UpdateOverrideSet500", UpdateOverrideSet500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteOverrideSet": (id, options: Parameters<Punktfunk["deleteOverrideSet"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/library/overrides/sets/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options?.params?.["as"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(DeleteOverrideSet200),
      "401": decodeError("DeleteOverrideSet401", DeleteOverrideSet401),
      "404": decodeError("DeleteOverrideSet404", DeleteOverrideSet404),
      "500": decodeError("DeleteOverrideSet500", DeleteOverrideSet500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setSourceOverrides": (source, options: Parameters<Punktfunk["setSourceOverrides"]>[1]) => __makePathRequest(HttpClientRequest.put, [source], () => "/api/v1/library/overrides/sources/" + __encodePathParam(source) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetSourceOverrides200),
      "400": decodeError("SetSourceOverrides400", SetSourceOverrides400),
      "401": decodeError("SetSourceOverrides401", SetSourceOverrides401),
      "403": decodeError("SetSourceOverrides403", SetSourceOverrides403),
      "404": decodeError("SetSourceOverrides404", SetSourceOverrides404),
      "500": decodeError("SetSourceOverrides500", SetSourceOverrides500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listOwnTitles": (options: Parameters<Punktfunk["listOwnTitles"]>[0]) => HttpClientRequest.get("/api/v1/library/own").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListOwnTitles200),
      "401": decodeError("ListOwnTitles401", ListOwnTitles401),
      orElse: unexpectedStatus
    }))
    ),
    "storeOwnTitles": (options: Parameters<Punktfunk["storeOwnTitles"]>[0]) => HttpClientRequest.put("/api/v1/library/own").pipe(
      HttpClientRequest.setUrlParams({ "as": options.params["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("StoreOwnTitles400", StoreOwnTitles400),
      "401": decodeError("StoreOwnTitles401", StoreOwnTitles401),
      "403": decodeError("StoreOwnTitles403", StoreOwnTitles403),
      "404": decodeError("StoreOwnTitles404", StoreOwnTitles404),
      "409": decodeError("StoreOwnTitles409", StoreOwnTitles409),
      "500": decodeError("StoreOwnTitles500", StoreOwnTitles500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "getLibraryPage": (options: Parameters<Punktfunk["getLibraryPage"]>[0]) => HttpClientRequest.get("/api/v1/library/page").pipe(
      HttpClientRequest.setUrlParams({ "limit": options?.params?.["limit"] as any, "cursor": options?.params?.["cursor"] as any, "q": options?.params?.["q"] as any, "provider": options?.params?.["provider"] as any, "platform": options?.params?.["platform"] as any, "role": options?.params?.["role"] as any, "id": options?.params?.["id"] as any, "install": options?.params?.["install"] as any, "age": options?.params?.["age"] as any, "hidden": options?.params?.["hidden"] as any, "as": options?.params?.["as"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetLibraryPage200),
      "400": decodeError("GetLibraryPage400", GetLibraryPage400),
      "401": decodeError("GetLibraryPage401", GetLibraryPage401),
      "404": decodeError("GetLibraryPage404", GetLibraryPage404),
      orElse: unexpectedStatus
    }))
    ),
    "setLibraryArtPick": (id, options: Parameters<Punktfunk["setLibraryArtPick"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/library/picks/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetLibraryArtPick200),
      "400": decodeError("SetLibraryArtPick400", SetLibraryArtPick400),
      "401": decodeError("SetLibraryArtPick401", SetLibraryArtPick401),
      "404": decodeError("SetLibraryArtPick404", SetLibraryArtPick404),
      "500": decodeError("SetLibraryArtPick500", SetLibraryArtPick500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "reconcileProviderEntries": (provider, options: Parameters<Punktfunk["reconcileProviderEntries"]>[1]) => __makePathRequest(HttpClientRequest.put, [provider], () => "/api/v1/library/provider/" + __encodePathParam(provider) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "store": options.params?.["store"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ReconcileProviderEntries200),
      "400": decodeError("ReconcileProviderEntries400", ReconcileProviderEntries400),
      "401": decodeError("ReconcileProviderEntries401", ReconcileProviderEntries401),
      "409": decodeError("ReconcileProviderEntries409", ReconcileProviderEntries409),
      "500": decodeError("ReconcileProviderEntries500", ReconcileProviderEntries500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteProviderEntries": (provider, options: Parameters<Punktfunk["deleteProviderEntries"]>[1]) => __makePathRequest(HttpClientRequest.delete, [provider], () => "/api/v1/library/provider/" + __encodePathParam(provider) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(DeleteProviderEntries200),
      "400": decodeError("DeleteProviderEntries400", DeleteProviderEntries400),
      "401": decodeError("DeleteProviderEntries401", DeleteProviderEntries401),
      "500": decodeError("DeleteProviderEntries500", DeleteProviderEntries500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "reportProviderAccounts": (provider, options: Parameters<Punktfunk["reportProviderAccounts"]>[1]) => __makePathRequest(HttpClientRequest.put, [provider], () => "/api/v1/library/provider/" + __encodePathParam(provider) + "/accounts").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("ReportProviderAccounts400", ReportProviderAccounts400),
      "401": decodeError("ReportProviderAccounts401", ReportProviderAccounts401),
      "403": decodeError("ReportProviderAccounts403", ReportProviderAccounts403),
      "500": decodeError("ReportProviderAccounts500", ReportProviderAccounts500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "reportProviderDownloads": (provider, options: Parameters<Punktfunk["reportProviderDownloads"]>[1]) => __makePathRequest(HttpClientRequest.put, [provider], () => "/api/v1/library/provider/" + __encodePathParam(provider) + "/downloads").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ReportProviderDownloads200),
      "400": decodeError("ReportProviderDownloads400", ReportProviderDownloads400),
      "401": decodeError("ReportProviderDownloads401", ReportProviderDownloads401),
      "403": decodeError("ReportProviderDownloads403", ReportProviderDownloads403),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "reportProviderRunning": (provider, options: Parameters<Punktfunk["reportProviderRunning"]>[1]) => __makePathRequest(HttpClientRequest.put, [provider], () => "/api/v1/library/provider/" + __encodePathParam(provider) + "/running").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ReportProviderRunning200),
      "400": decodeError("ReportProviderRunning400", ReportProviderRunning400),
      "401": decodeError("ReportProviderRunning401", ReportProviderRunning401),
      "403": decodeError("ReportProviderRunning403", ReportProviderRunning403),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listLibraryScanners": (options: Parameters<Punktfunk["listLibraryScanners"]>[0]) => HttpClientRequest.get("/api/v1/library/scanners").pipe(
      HttpClientRequest.setUrlParams({ "as": options?.params?.["as"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListLibraryScanners200),
      "401": decodeError("ListLibraryScanners401", ListLibraryScanners401),
      "404": decodeError("ListLibraryScanners404", ListLibraryScanners404),
      orElse: unexpectedStatus
    }))
    ),
    "setLibraryScanner": (id, options: Parameters<Punktfunk["setLibraryScanner"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/library/scanners/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetLibraryScanner200),
      "401": decodeError("SetLibraryScanner401", SetLibraryScanner401),
      "403": decodeError("SetLibraryScanner403", SetLibraryScanner403),
      "404": decodeError("SetLibraryScanner404", SetLibraryScanner404),
      "500": decodeError("SetLibraryScanner500", SetLibraryScanner500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getLocalSummary": (options: Parameters<Punktfunk["getLocalSummary"]>[0]) => HttpClientRequest.get("/api/v1/local/summary").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetLocalSummary200),
      "401": decodeError("GetLocalSummary401", GetLocalSummary401),
      "404": decodeError("GetLocalSummary404", GetLocalSummary404),
      orElse: unexpectedStatus
    }))
    ),
    "logsGet": (options: Parameters<Punktfunk["logsGet"]>[0]) => HttpClientRequest.get("/api/v1/logs").pipe(
      HttpClientRequest.setUrlParams({ "after": options?.params?.["after"] as any, "limit": options?.params?.["limit"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(LogsGet200),
      "401": decodeError("LogsGet401", LogsGet401),
      orElse: unexpectedStatus
    }))
    ),
    "listNativeClients": (options: Parameters<Punktfunk["listNativeClients"]>[0]) => HttpClientRequest.get("/api/v1/native/clients").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListNativeClients200),
      "401": decodeError("ListNativeClients401", ListNativeClients401),
      orElse: unexpectedStatus
    }))
    ),
    "unpairAllNativeClients": (options: Parameters<Punktfunk["unpairAllNativeClients"]>[0]) => HttpClientRequest.delete("/api/v1/native/clients").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UnpairAllNativeClients200),
      "401": decodeError("UnpairAllNativeClients401", UnpairAllNativeClients401),
      "500": decodeError("UnpairAllNativeClients500", UnpairAllNativeClients500),
      "503": decodeError("UnpairAllNativeClients503", UnpairAllNativeClients503),
      orElse: unexpectedStatus
    }))
    ),
    "unpairNativeClient": (fingerprint, options: Parameters<Punktfunk["unpairNativeClient"]>[1]) => __makePathRequest(HttpClientRequest.delete, [fingerprint], () => "/api/v1/native/clients/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("UnpairNativeClient401", UnpairNativeClient401),
      "404": decodeError("UnpairNativeClient404", UnpairNativeClient404),
      "503": decodeError("UnpairNativeClient503", UnpairNativeClient503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "updateNativeClientAccess": (fingerprint, options: Parameters<Punktfunk["updateNativeClientAccess"]>[1]) => __makePathRequest(HttpClientRequest.patch, [fingerprint], () => "/api/v1/native/clients/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UpdateNativeClientAccess200),
      "400": decodeError("UpdateNativeClientAccess400", UpdateNativeClientAccess400),
      "401": decodeError("UpdateNativeClientAccess401", UpdateNativeClientAccess401),
      "404": decodeError("UpdateNativeClientAccess404", UpdateNativeClientAccess404),
      "500": decodeError("UpdateNativeClientAccess500", UpdateNativeClientAccess500),
      "503": decodeError("UpdateNativeClientAccess503", UpdateNativeClientAccess503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getNativePairing": (options: Parameters<Punktfunk["getNativePairing"]>[0]) => HttpClientRequest.get("/api/v1/native/pair").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetNativePairing200),
      "401": decodeError("GetNativePairing401", GetNativePairing401),
      orElse: unexpectedStatus
    }))
    ),
    "disarmNativePairing": (options: Parameters<Punktfunk["disarmNativePairing"]>[0]) => HttpClientRequest.delete("/api/v1/native/pair").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DisarmNativePairing401", DisarmNativePairing401),
      "503": decodeError("DisarmNativePairing503", DisarmNativePairing503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "armNativePairing": (options: Parameters<Punktfunk["armNativePairing"]>[0]) => HttpClientRequest.post("/api/v1/native/pair/arm").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ArmNativePairing200),
      "400": decodeError("ArmNativePairing400", ArmNativePairing400),
      "401": decodeError("ArmNativePairing401", ArmNativePairing401),
      "409": decodeError("ArmNativePairing409", ArmNativePairing409),
      "503": decodeError("ArmNativePairing503", ArmNativePairing503),
      orElse: unexpectedStatus
    }))
    ),
    "listPendingDevices": (options: Parameters<Punktfunk["listPendingDevices"]>[0]) => HttpClientRequest.get("/api/v1/native/pending").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListPendingDevices200),
      "401": decodeError("ListPendingDevices401", ListPendingDevices401),
      orElse: unexpectedStatus
    }))
    ),
    "approvePendingDevice": (id, options: Parameters<Punktfunk["approvePendingDevice"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/native/pending/" + __encodePathParam(id) + "/approve").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ApprovePendingDevice200),
      "400": decodeError("ApprovePendingDevice400", ApprovePendingDevice400),
      "401": decodeError("ApprovePendingDevice401", ApprovePendingDevice401),
      "404": decodeError("ApprovePendingDevice404", ApprovePendingDevice404),
      "409": decodeError("ApprovePendingDevice409", ApprovePendingDevice409),
      "500": decodeError("ApprovePendingDevice500", ApprovePendingDevice500),
      "503": decodeError("ApprovePendingDevice503", ApprovePendingDevice503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "denyPendingDevice": (id, options: Parameters<Punktfunk["denyPendingDevice"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/native/pending/" + __encodePathParam(id) + "/deny").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DenyPendingDevice401", DenyPendingDevice401),
      "404": decodeError("DenyPendingDevice404", DenyPendingDevice404),
      "503": decodeError("DenyPendingDevice503", DenyPendingDevice503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getPairingStatus": (options: Parameters<Punktfunk["getPairingStatus"]>[0]) => HttpClientRequest.get("/api/v1/pair").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPairingStatus200),
      "401": decodeError("GetPairingStatus401", GetPairingStatus401),
      orElse: unexpectedStatus
    }))
    ),
    "submitPairingPin": (options: Parameters<Punktfunk["submitPairingPin"]>[0]) => HttpClientRequest.post("/api/v1/pair/pin").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("SubmitPairingPin400", SubmitPairingPin400),
      "401": decodeError("SubmitPairingPin401", SubmitPairingPin401),
      "409": decodeError("SubmitPairingPin409", SubmitPairingPin409),
      "415": decodeError("SubmitPairingPin415", SubmitPairingPin415),
      "422": decodeError("SubmitPairingPin422", SubmitPairingPin422),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "getPluginAccess": (options: Parameters<Punktfunk["getPluginAccess"]>[0]) => HttpClientRequest.get("/api/v1/plugin-access").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPluginAccess200),
      "401": decodeError("GetPluginAccess401", GetPluginAccess401),
      "403": decodeError("GetPluginAccess403", GetPluginAccess403),
      orElse: unexpectedStatus
    }))
    ),
    "changePluginNet": (options: Parameters<Punktfunk["changePluginNet"]>[0]) => HttpClientRequest.post("/api/v1/plugin-access/net/change").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("ChangePluginNet400", ChangePluginNet400),
      "401": decodeError("ChangePluginNet401", ChangePluginNet401),
      "403": decodeError("ChangePluginNet403", ChangePluginNet403),
      "404": decodeError("ChangePluginNet404", ChangePluginNet404),
      "503": decodeError("ChangePluginNet503", ChangePluginNet503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "readPluginNetFile": (options: Parameters<Punktfunk["readPluginNetFile"]>[0]) => HttpClientRequest.get("/api/v1/plugin-access/net/file").pipe(
      HttpClientRequest.setUrlParams({ "path": options.params["path"] as any, "offset": options.params["offset"] as any, "length": options.params["length"] as any }),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeBinary,
      "400": decodeError("ReadPluginNetFile400", ReadPluginNetFile400),
      "401": decodeError("ReadPluginNetFile401", ReadPluginNetFile401),
      "403": decodeError("ReadPluginNetFile403", ReadPluginNetFile403),
      "404": decodeError("ReadPluginNetFile404", ReadPluginNetFile404),
      "503": decodeError("ReadPluginNetFile503", ReadPluginNetFile503),
      orElse: unexpectedStatus
    }))
    ),
    "readPluginNetFileStream": (options) => HttpClientRequest.get("/api/v1/plugin-access/net/file").pipe(
      HttpClientRequest.setUrlParams({ "path": options.params["path"] as any, "offset": options.params["offset"] as any, "length": options.params["length"] as any }),
      binaryRequest
    ),
    "writePluginNetFile": (options: Parameters<Punktfunk["writePluginNetFile"]>[0]) => HttpClientRequest.put("/api/v1/plugin-access/net/file").pipe(
      HttpClientRequest.setUrlParams({ "path": options.params["path"] as any, "offset": options.params["offset"] as any }),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(WritePluginNetFile200),
      "400": decodeError("WritePluginNetFile400", WritePluginNetFile400),
      "401": decodeError("WritePluginNetFile401", WritePluginNetFile401),
      "403": decodeError("WritePluginNetFile403", WritePluginNetFile403),
      "404": decodeError("WritePluginNetFile404", WritePluginNetFile404),
      "409": decodeError("WritePluginNetFile409", WritePluginNetFile409),
      "413": decodeError("WritePluginNetFile413", WritePluginNetFile413),
      "503": decodeError("WritePluginNetFile503", WritePluginNetFile503),
      orElse: unexpectedStatus
    }))
    ),
    "getPluginNetTree": (options: Parameters<Punktfunk["getPluginNetTree"]>[0]) => HttpClientRequest.get("/api/v1/plugin-access/net/tree").pipe(
      HttpClientRequest.setUrlParams({ "path": options.params["path"] as any, "depth": options.params["depth"] as any }),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPluginNetTree200),
      "400": decodeError("GetPluginNetTree400", GetPluginNetTree400),
      "401": decodeError("GetPluginNetTree401", GetPluginNetTree401),
      "403": decodeError("GetPluginNetTree403", GetPluginNetTree403),
      "404": decodeError("GetPluginNetTree404", GetPluginNetTree404),
      "503": decodeError("GetPluginNetTree503", GetPluginNetTree503),
      orElse: unexpectedStatus
    }))
    ),
    "getPluginAccessRequests": (options: Parameters<Punktfunk["getPluginAccessRequests"]>[0]) => HttpClientRequest.get("/api/v1/plugin-access/requests").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPluginAccessRequests200),
      "401": decodeError("GetPluginAccessRequests401", GetPluginAccessRequests401),
      "403": decodeError("GetPluginAccessRequests403", GetPluginAccessRequests403),
      orElse: unexpectedStatus
    }))
    ),
    "requestPluginAccess": (options: Parameters<Punktfunk["requestPluginAccess"]>[0]) => HttpClientRequest.post("/api/v1/plugin-access/requests").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(RequestPluginAccess200),
      "401": decodeError("RequestPluginAccess401", RequestPluginAccess401),
      "403": decodeError("RequestPluginAccess403", RequestPluginAccess403),
      "500": decodeError("RequestPluginAccess500", RequestPluginAccess500),
      orElse: unexpectedStatus
    }))
    ),
    "decidePluginAccess": (plugin, options: Parameters<Punktfunk["decidePluginAccess"]>[1]) => __makePathRequest(HttpClientRequest.post, [plugin], () => "/api/v1/plugin-access/" + __encodePathParam(plugin) + "/decide").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "200": decodeSuccess(DecidePluginAccess200),
      "202": decodeSuccess(DecidePluginAccess202),
      "400": decodeError("DecidePluginAccess400", DecidePluginAccess400),
      "401": decodeError("DecidePluginAccess401", DecidePluginAccess401),
      "403": decodeError("DecidePluginAccess403", DecidePluginAccess403),
      "404": decodeError("DecidePluginAccess404", DecidePluginAccess404),
      "500": decodeError("DecidePluginAccess500", DecidePluginAccess500),
      "503": decodeError("DecidePluginAccess503", DecidePluginAccess503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "releasePluginAccess": (plugin, options: Parameters<Punktfunk["releasePluginAccess"]>[1]) => __makePathRequest(HttpClientRequest.post, [plugin], () => "/api/v1/plugin-access/" + __encodePathParam(plugin) + "/release").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "200": decodeSuccess(ReleasePluginAccess200),
      "202": decodeSuccess(ReleasePluginAccess202),
      "400": decodeError("ReleasePluginAccess400", ReleasePluginAccess400),
      "401": decodeError("ReleasePluginAccess401", ReleasePluginAccess401),
      "403": decodeError("ReleasePluginAccess403", ReleasePluginAccess403),
      "500": decodeError("ReleasePluginAccess500", ReleasePluginAccess500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listPlugins": (options: Parameters<Punktfunk["listPlugins"]>[0]) => HttpClientRequest.get("/api/v1/plugins").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListPlugins200),
      "401": decodeError("ListPlugins401", ListPlugins401),
      orElse: unexpectedStatus
    }))
    ),
    "ingestPluginLogs": (options: Parameters<Punktfunk["ingestPluginLogs"]>[0]) => HttpClientRequest.post("/api/v1/plugins/logs").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("IngestPluginLogs400", IngestPluginLogs400),
      "401": decodeError("IngestPluginLogs401", IngestPluginLogs401),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "registerPlugin": (id, options: Parameters<Punktfunk["registerPlugin"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/plugins/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("RegisterPlugin400", RegisterPlugin400),
      "401": decodeError("RegisterPlugin401", RegisterPlugin401),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deregisterPlugin": (id, options: Parameters<Punktfunk["deregisterPlugin"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/plugins/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DeregisterPlugin401", DeregisterPlugin401),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getPluginUiCredential": (id, options: Parameters<Punktfunk["getPluginUiCredential"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/plugins/" + __encodePathParam(id) + "/ui-credential").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPluginUiCredential200),
      "401": decodeError("GetPluginUiCredential401", GetPluginUiCredential401),
      "404": decodeError("GetPluginUiCredential404", GetPluginUiCredential404),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "attachPluginUi": (id, options: Parameters<Punktfunk["attachPluginUi"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/plugins/" + __encodePathParam(id) + "/ui/attach").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "400": decodeError("AttachPluginUi400", AttachPluginUi400),
      "401": decodeError("AttachPluginUi401", AttachPluginUi401),
      "403": decodeError("AttachPluginUi403", AttachPluginUi403),
      "101": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listProfiles": (options: Parameters<Punktfunk["listProfiles"]>[0]) => HttpClientRequest.get("/api/v1/profiles").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListProfiles200),
      "401": decodeError("ListProfiles401", ListProfiles401),
      "404": decodeError("ListProfiles404", ListProfiles404),
      orElse: unexpectedStatus
    }))
    ),
    "createProfile": (options: Parameters<Punktfunk["createProfile"]>[0]) => HttpClientRequest.post("/api/v1/profiles").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(CreateProfile201),
      "400": decodeError("CreateProfile400", CreateProfile400),
      "401": decodeError("CreateProfile401", CreateProfile401),
      "409": decodeError("CreateProfile409", CreateProfile409),
      "422": decodeError("CreateProfile422", CreateProfile422),
      "429": decodeError("CreateProfile429", CreateProfile429),
      "503": decodeError("CreateProfile503", CreateProfile503),
      orElse: unexpectedStatus
    }))
    ),
    "setDefaultProfile": (options: Parameters<Punktfunk["setDefaultProfile"]>[0]) => HttpClientRequest.put("/api/v1/profiles/default").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "401": decodeError("SetDefaultProfile401", SetDefaultProfile401),
      "404": decodeError("SetDefaultProfile404", SetDefaultProfile404),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "getSeatsDoctor": (options: Parameters<Punktfunk["getSeatsDoctor"]>[0]) => HttpClientRequest.get("/api/v1/profiles/doctor").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetSeatsDoctor200),
      "401": decodeError("GetSeatsDoctor401", GetSeatsDoctor401),
      "409": decodeError("GetSeatsDoctor409", GetSeatsDoctor409),
      "503": decodeError("GetSeatsDoctor503", GetSeatsDoctor503),
      orElse: unexpectedStatus
    }))
    ),
    "setDoor": (options: Parameters<Punktfunk["setDoor"]>[0]) => HttpClientRequest.put("/api/v1/profiles/door").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "401": decodeError("SetDoor401", SetDoor401),
      "403": decodeError("SetDoor403", SetDoor403),
      "409": decodeError("SetDoor409", SetDoor409),
      "502": decodeError("SetDoor502", SetDoor502),
      "503": decodeError("SetDoor503", SetDoor503),
      "202": () => Effect.void,
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "enumerateProfiles": (options: Parameters<Punktfunk["enumerateProfiles"]>[0]) => HttpClientRequest.get("/api/v1/profiles/enumerate").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(EnumerateProfiles200),
      "401": decodeError("EnumerateProfiles401", EnumerateProfiles401),
      "404": decodeError("EnumerateProfiles404", EnumerateProfiles404),
      orElse: unexpectedStatus
    }))
    ),
    "listDeskPads": (options: Parameters<Punktfunk["listDeskPads"]>[0]) => HttpClientRequest.get("/api/v1/profiles/pads").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListDeskPads200),
      "401": decodeError("ListDeskPads401", ListDeskPads401),
      "503": decodeError("ListDeskPads503", ListDeskPads503),
      orElse: unexpectedStatus
    }))
    ),
    "setDeskPadHolder": (key, options: Parameters<Punktfunk["setDeskPadHolder"]>[1]) => __makePathRequest(HttpClientRequest.put, [key], () => "/api/v1/profiles/pads/" + __encodePathParam(key) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetDeskPadHolder200),
      "400": decodeError("SetDeskPadHolder400", SetDeskPadHolder400),
      "401": decodeError("SetDeskPadHolder401", SetDeskPadHolder401),
      "404": decodeError("SetDeskPadHolder404", SetDeskPadHolder404),
      "409": decodeError("SetDeskPadHolder409", SetDeskPadHolder409),
      "503": decodeError("SetDeskPadHolder503", SetDeskPadHolder503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setDeskPadLabel": (key, options: Parameters<Punktfunk["setDeskPadLabel"]>[1]) => __makePathRequest(HttpClientRequest.put, [key], () => "/api/v1/profiles/pads/" + __encodePathParam(key) + "/label").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetDeskPadLabel200),
      "400": decodeError("SetDeskPadLabel400", SetDeskPadLabel400),
      "401": decodeError("SetDeskPadLabel401", SetDeskPadLabel401),
      "409": decodeError("SetDeskPadLabel409", SetDeskPadLabel409),
      "500": decodeError("SetDeskPadLabel500", SetDeskPadLabel500),
      "503": decodeError("SetDeskPadLabel503", SetDeskPadLabel503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getSeating": (options: Parameters<Punktfunk["getSeating"]>[0]) => HttpClientRequest.get("/api/v1/profiles/seating").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetSeating200),
      "401": decodeError("GetSeating401", GetSeating401),
      "503": decodeError("GetSeating503", GetSeating503),
      orElse: unexpectedStatus
    }))
    ),
    "setSeating": (options: Parameters<Punktfunk["setSeating"]>[0]) => HttpClientRequest.put("/api/v1/profiles/seating").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetSeating200),
      "401": decodeError("SetSeating401", SetSeating401),
      "409": decodeError("SetSeating409", SetSeating409),
      "503": decodeError("SetSeating503", SetSeating503),
      orElse: unexpectedStatus
    }))
    ),
    "windowsAccounts": (options: Parameters<Punktfunk["windowsAccounts"]>[0]) => HttpClientRequest.get("/api/v1/profiles/windows-accounts").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(WindowsAccounts200),
      "401": decodeError("WindowsAccounts401", WindowsAccounts401),
      orElse: unexpectedStatus
    }))
    ),
    "updateProfile": (id, options: Parameters<Punktfunk["updateProfile"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UpdateProfile200),
      "400": decodeError("UpdateProfile400", UpdateProfile400),
      "401": decodeError("UpdateProfile401", UpdateProfile401),
      "404": decodeError("UpdateProfile404", UpdateProfile404),
      "409": decodeError("UpdateProfile409", UpdateProfile409),
      "503": decodeError("UpdateProfile503", UpdateProfile503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteProfile": (id, options: Parameters<Punktfunk["deleteProfile"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setUrlParams({ "erase": options?.params?.["erase"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DeleteProfile401", DeleteProfile401),
      "404": decodeError("DeleteProfile404", DeleteProfile404),
      "409": decodeError("DeleteProfile409", DeleteProfile409),
      "503": decodeError("DeleteProfile503", DeleteProfile503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getProfileAvatar": (id, options: Parameters<Punktfunk["getProfileAvatar"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/avatar").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.setHeaders({ "If-None-Match": options?.params?.["If-None-Match"] ?? undefined }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "200": decodeBinary,
      "401": decodeError("GetProfileAvatar401", GetProfileAvatar401),
      "404": decodeError("GetProfileAvatar404", GetProfileAvatar404),
      "304": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getProfileAvatarStream": (id, options) => Stream.unwrap(__makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/avatar").pipe(
    Effect.map((request) => request.pipe(
      HttpClientRequest.setHeaders({ "If-None-Match": options?.params?.["If-None-Match"] ?? undefined }),
      binaryRequest
    ))
  )),
    "setProfileAvatar": (id, options: Parameters<Punktfunk["setProfileAvatar"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/avatar").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "400": decodeError("SetProfileAvatar400", SetProfileAvatar400),
      "401": decodeError("SetProfileAvatar401", SetProfileAvatar401),
      "404": decodeError("SetProfileAvatar404", SetProfileAvatar404),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deleteProfileAvatar": (id, options: Parameters<Punktfunk["deleteProfileAvatar"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/avatar").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DeleteProfileAvatar401", DeleteProfileAvatar401),
      "404": decodeError("DeleteProfileAvatar404", DeleteProfileAvatar404),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "listProfileDevices": (id, options: Parameters<Punktfunk["listProfileDevices"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/devices").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListProfileDevices200),
      "401": decodeError("ListProfileDevices401", ListProfileDevices401),
      "404": decodeError("ListProfileDevices404", ListProfileDevices404),
      "409": decodeError("ListProfileDevices409", ListProfileDevices409),
      "503": decodeError("ListProfileDevices503", ListProfileDevices503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "addProfileDevice": (id, options: Parameters<Punktfunk["addProfileDevice"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/devices").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(AddProfileDevice200),
      "400": decodeError("AddProfileDevice400", AddProfileDevice400),
      "401": decodeError("AddProfileDevice401", AddProfileDevice401),
      "404": decodeError("AddProfileDevice404", AddProfileDevice404),
      "409": decodeError("AddProfileDevice409", AddProfileDevice409),
      "422": decodeError("AddProfileDevice422", AddProfileDevice422),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "signOutProfileDevices": (id, options: Parameters<Punktfunk["signOutProfileDevices"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/devices").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("SignOutProfileDevices401", SignOutProfileDevices401),
      "404": decodeError("SignOutProfileDevices404", SignOutProfileDevices404),
      "409": decodeError("SignOutProfileDevices409", SignOutProfileDevices409),
      "503": decodeError("SignOutProfileDevices503", SignOutProfileDevices503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "signOutProfileDevice": (id, fingerprint, options: Parameters<Punktfunk["signOutProfileDevice"]>[2]) => __makePathRequest(HttpClientRequest.delete, [id, fingerprint], () => "/api/v1/profiles/" + __encodePathParam(id) + "/devices/" + __encodePathParam(fingerprint) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "400": decodeError("SignOutProfileDevice400", SignOutProfileDevice400),
      "401": decodeError("SignOutProfileDevice401", SignOutProfileDevice401),
      "404": decodeError("SignOutProfileDevice404", SignOutProfileDevice404),
      "409": decodeError("SignOutProfileDevice409", SignOutProfileDevice409),
      "503": decodeError("SignOutProfileDevice503", SignOutProfileDevice503),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "endProfileSession": (id, options: Parameters<Punktfunk["endProfileSession"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/end").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(EndProfileSession200),
      "401": decodeError("EndProfileSession401", EndProfileSession401),
      "404": decodeError("EndProfileSession404", EndProfileSession404),
      "409": decodeError("EndProfileSession409", EndProfileSession409),
      "503": decodeError("EndProfileSession503", EndProfileSession503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getProfileLock": (id, options: Parameters<Punktfunk["getProfileLock"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/lock").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetProfileLock200),
      "401": decodeError("GetProfileLock401", GetProfileLock401),
      "404": decodeError("GetProfileLock404", GetProfileLock404),
      "409": decodeError("GetProfileLock409", GetProfileLock409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "lockProfile": (id, options: Parameters<Punktfunk["lockProfile"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/lock").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(LockProfile200),
      "400": decodeError("LockProfile400", LockProfile400),
      "401": decodeError("LockProfile401", LockProfile401),
      "404": decodeError("LockProfile404", LockProfile404),
      "409": decodeError("LockProfile409", LockProfile409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "unlockProfile": (id, options: Parameters<Punktfunk["unlockProfile"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/lock").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UnlockProfile200),
      "401": decodeError("UnlockProfile401", UnlockProfile401),
      "404": decodeError("UnlockProfile404", UnlockProfile404),
      "409": decodeError("UnlockProfile409", UnlockProfile409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setProfilePin": (id, options: Parameters<Punktfunk["setProfilePin"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/lock/pin").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetProfilePin200),
      "400": decodeError("SetProfilePin400", SetProfilePin400),
      "401": decodeError("SetProfilePin401", SetProfilePin401),
      "404": decodeError("SetProfilePin404", SetProfilePin404),
      "409": decodeError("SetProfilePin409", SetProfilePin409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "clearProfilePin": (id, options: Parameters<Punktfunk["clearProfilePin"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/lock/pin").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ClearProfilePin200),
      "401": decodeError("ClearProfilePin401", ClearProfilePin401),
      "404": decodeError("ClearProfilePin404", ClearProfilePin404),
      "409": decodeError("ClearProfilePin409", ClearProfilePin409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "startProfileSeat": (id, options: Parameters<Punktfunk["startProfileSeat"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/start").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(StartProfileSeat200),
      "401": decodeError("StartProfileSeat401", StartProfileSeat401),
      "404": decodeError("StartProfileSeat404", StartProfileSeat404),
      "409": decodeError("StartProfileSeat409", StartProfileSeat409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "stopProfileSeat": (id, options: Parameters<Punktfunk["stopProfileSeat"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/stop").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(StopProfileSeat200),
      "401": decodeError("StopProfileSeat401", StopProfileSeat401),
      "404": decodeError("StopProfileSeat404", StopProfileSeat404),
      "409": decodeError("StopProfileSeat409", StopProfileSeat409),
      "503": decodeError("StopProfileSeat503", StopProfileSeat503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "unlockChallenge": (id, options: Parameters<Punktfunk["unlockChallenge"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/unlock-challenge").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UnlockChallenge200),
      "400": decodeError("UnlockChallenge400", UnlockChallenge400),
      "401": decodeError("UnlockChallenge401", UnlockChallenge401),
      "403": decodeError("UnlockChallenge403", UnlockChallenge403),
      "404": decodeError("UnlockChallenge404", UnlockChallenge404),
      "409": decodeError("UnlockChallenge409", UnlockChallenge409),
      "503": decodeError("UnlockChallenge503", UnlockChallenge503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "wakeProfile": (id, options: Parameters<Punktfunk["wakeProfile"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/profiles/" + __encodePathParam(id) + "/wake").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(WakeProfile200),
      "401": decodeError("WakeProfile401", WakeProfile401),
      "403": decodeError("WakeProfile403", WakeProfile403),
      "404": decodeError("WakeProfile404", WakeProfile404),
      "409": decodeError("WakeProfile409", WakeProfile409),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "stopSession": (options: Parameters<Punktfunk["stopSession"]>[0]) => HttpClientRequest.delete("/api/v1/session").pipe(
      HttpClientRequest.setUrlParams({ "reason": options?.params?.["reason"] as any, "by": options?.params?.["by"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("StopSession401", StopSession401),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "requestIdr": (options: Parameters<Punktfunk["requestIdr"]>[0]) => HttpClientRequest.post("/api/v1/session/idr").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("RequestIdr401", RequestIdr401),
      "409": decodeError("RequestIdr409", RequestIdr409),
      "202": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "getRecentSessions": (options: Parameters<Punktfunk["getRecentSessions"]>[0]) => HttpClientRequest.get("/api/v1/session/last").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetRecentSessions200),
      "401": decodeError("GetRecentSessions401", GetRecentSessions401),
      orElse: unexpectedStatus
    }))
    ),
    "getSessionSettings": (options: Parameters<Punktfunk["getSessionSettings"]>[0]) => HttpClientRequest.get("/api/v1/session/settings").pipe(
      HttpClientRequest.setUrlParams({ "as": options?.params?.["as"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetSessionSettings200),
      "401": decodeError("GetSessionSettings401", GetSessionSettings401),
      "404": decodeError("GetSessionSettings404", GetSessionSettings404),
      "409": decodeError("GetSessionSettings409", GetSessionSettings409),
      orElse: unexpectedStatus
    }))
    ),
    "setSessionSettings": (options: Parameters<Punktfunk["setSessionSettings"]>[0]) => HttpClientRequest.put("/api/v1/session/settings").pipe(
      HttpClientRequest.setUrlParams({ "as": options.params?.["as"] as any }),
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetSessionSettings200),
      "400": decodeError("SetSessionSettings400", SetSessionSettings400),
      "401": decodeError("SetSessionSettings401", SetSessionSettings401),
      "403": decodeError("SetSessionSettings403", SetSessionSettings403),
      "404": decodeError("SetSessionSettings404", SetSessionSettings404),
      "409": decodeError("SetSessionSettings409", SetSessionSettings409),
      "500": decodeError("SetSessionSettings500", SetSessionSettings500),
      orElse: unexpectedStatus
    }))
    ),
    "clearSessionSettings": (options: Parameters<Punktfunk["clearSessionSettings"]>[0]) => HttpClientRequest.delete("/api/v1/session/settings").pipe(
      HttpClientRequest.setUrlParams({ "as": options.params["as"] as any }),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ClearSessionSettings200),
      "400": decodeError("ClearSessionSettings400", ClearSessionSettings400),
      "401": decodeError("ClearSessionSettings401", ClearSessionSettings401),
      "403": decodeError("ClearSessionSettings403", ClearSessionSettings403),
      "404": decodeError("ClearSessionSettings404", ClearSessionSettings404),
      "409": decodeError("ClearSessionSettings409", ClearSessionSettings409),
      "500": decodeError("ClearSessionSettings500", ClearSessionSettings500),
      orElse: unexpectedStatus
    }))
    ),
    "stopOneSession": (id, options: Parameters<Punktfunk["stopOneSession"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/session/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("StopOneSession401", StopOneSession401),
      "404": decodeError("StopOneSession404", StopOneSession404),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setSessionAccess": (id, options: Parameters<Punktfunk["setSessionAccess"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/session/" + __encodePathParam(id) + "/access").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetSessionAccess200),
      "400": decodeError("SetSessionAccess400", SetSessionAccess400),
      "401": decodeError("SetSessionAccess401", SetSessionAccess401),
      "404": decodeError("SetSessionAccess404", SetSessionAccess404),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "setSessionAudio": (id, options: Parameters<Punktfunk["setSessionAudio"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/session/" + __encodePathParam(id) + "/audio").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "401": decodeError("SetSessionAudio401", SetSessionAudio401),
      "404": decodeError("SetSessionAudio404", SetSessionAudio404),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "requestSessionIdr": (id, options: Parameters<Punktfunk["requestSessionIdr"]>[1]) => __makePathRequest(HttpClientRequest.post, [id], () => "/api/v1/session/" + __encodePathParam(id) + "/idr").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("RequestSessionIdr401", RequestSessionIdr401),
      "404": decodeError("RequestSessionIdr404", RequestSessionIdr404),
      "202": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "streamSessionPads": (id, options: Parameters<Punktfunk["streamSessionPads"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/session/" + __encodePathParam(id) + "/pads").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("StreamSessionPads401", StreamSessionPads401),
      "404": decodeError("StreamSessionPads404", StreamSessionPads404),
      "503": decodeError("StreamSessionPads503", StreamSessionPads503),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "streamSessionPadsSse": (id) => Stream.unwrap(__makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/session/" + __encodePathParam(id) + "/pads").pipe(
    Effect.map((request) => request.pipe(
      sseRequest(StreamSessionPads200Sse)
    ))
  )),
    "setSessionPlayer": (id, options: Parameters<Punktfunk["setSessionPlayer"]>[1]) => __makePathRequest(HttpClientRequest.put, [id], () => "/api/v1/session/" + __encodePathParam(id) + "/player").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetSessionPlayer200),
      "400": decodeError("SetSessionPlayer400", SetSessionPlayer400),
      "401": decodeError("SetSessionPlayer401", SetSessionPlayer401),
      "404": decodeError("SetSessionPlayer404", SetSessionPlayer404),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "statsCaptureLive": (options: Parameters<Punktfunk["statsCaptureLive"]>[0]) => HttpClientRequest.get("/api/v1/stats/capture/live").pipe(
      HttpClientRequest.setUrlParams({ "tail": options?.params?.["tail"] as any }),
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(StatsCaptureLive200),
      "401": decodeError("StatsCaptureLive401", StatsCaptureLive401),
      "404": decodeError("StatsCaptureLive404", StatsCaptureLive404),
      orElse: unexpectedStatus
    }))
    ),
    "statsCaptureStart": (options: Parameters<Punktfunk["statsCaptureStart"]>[0]) => HttpClientRequest.post("/api/v1/stats/capture/start").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(StatsCaptureStart200),
      "401": decodeError("StatsCaptureStart401", StatsCaptureStart401),
      orElse: unexpectedStatus
    }))
    ),
    "statsCaptureStatus": (options: Parameters<Punktfunk["statsCaptureStatus"]>[0]) => HttpClientRequest.get("/api/v1/stats/capture/status").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(StatsCaptureStatus200),
      "401": decodeError("StatsCaptureStatus401", StatsCaptureStatus401),
      orElse: unexpectedStatus
    }))
    ),
    "statsCaptureStop": (options: Parameters<Punktfunk["statsCaptureStop"]>[0]) => HttpClientRequest.post("/api/v1/stats/capture/stop").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "200": decodeSuccess(StatsCaptureStop200),
      "401": decodeError("StatsCaptureStop401", StatsCaptureStop401),
      "500": decodeError("StatsCaptureStop500", StatsCaptureStop500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "statsRecordingsList": (options: Parameters<Punktfunk["statsRecordingsList"]>[0]) => HttpClientRequest.get("/api/v1/stats/recordings").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(StatsRecordingsList200),
      "401": decodeError("StatsRecordingsList401", StatsRecordingsList401),
      orElse: unexpectedStatus
    }))
    ),
    "statsRecordingGet": (id, options: Parameters<Punktfunk["statsRecordingGet"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/stats/recordings/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(StatsRecordingGet200),
      "401": decodeError("StatsRecordingGet401", StatsRecordingGet401),
      "404": decodeError("StatsRecordingGet404", StatsRecordingGet404),
      "500": decodeError("StatsRecordingGet500", StatsRecordingGet500),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "statsRecordingDelete": (id, options: Parameters<Punktfunk["statsRecordingDelete"]>[1]) => __makePathRequest(HttpClientRequest.delete, [id], () => "/api/v1/stats/recordings/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("StatsRecordingDelete401", StatsRecordingDelete401),
      "404": decodeError("StatsRecordingDelete404", StatsRecordingDelete404),
      "500": decodeError("StatsRecordingDelete500", StatsRecordingDelete500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "getStatus": (options: Parameters<Punktfunk["getStatus"]>[0]) => HttpClientRequest.get("/api/v1/status").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetStatus200),
      "401": decodeError("GetStatus401", GetStatus401),
      orElse: unexpectedStatus
    }))
    ),
    "listSteamEntries": (options: Parameters<Punktfunk["listSteamEntries"]>[0]) => HttpClientRequest.get("/api/v1/steam/entries").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListSteamEntries200),
      "401": decodeError("ListSteamEntries401", ListSteamEntries401),
      orElse: unexpectedStatus
    }))
    ),
    "setSteamEntries": (options: Parameters<Punktfunk["setSteamEntries"]>[0]) => HttpClientRequest.put("/api/v1/steam/entries").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("SetSteamEntries400", SetSteamEntries400),
      "401": decodeError("SetSteamEntries401", SetSteamEntries401),
      "500": decodeError("SetSteamEntries500", SetSteamEntries500),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ),
    "getPluginCatalog": (options: Parameters<Punktfunk["getPluginCatalog"]>[0]) => HttpClientRequest.get("/api/v1/store/catalog").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPluginCatalog200),
      "401": decodeError("GetPluginCatalog401", GetPluginCatalog401),
      "403": decodeError("GetPluginCatalog403", GetPluginCatalog403),
      orElse: unexpectedStatus
    }))
    ),
    "installPlugin": (options: Parameters<Punktfunk["installPlugin"]>[0]) => HttpClientRequest.post("/api/v1/store/install").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(InstallPlugin202),
      "400": decodeError("InstallPlugin400", InstallPlugin400),
      "401": decodeError("InstallPlugin401", InstallPlugin401),
      "403": decodeError("InstallPlugin403", InstallPlugin403),
      "409": decodeError("InstallPlugin409", InstallPlugin409),
      orElse: unexpectedStatus
    }))
    ),
    "listInstalledPlugins": (options: Parameters<Punktfunk["listInstalledPlugins"]>[0]) => HttpClientRequest.get("/api/v1/store/installed").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListInstalledPlugins200),
      "401": decodeError("ListInstalledPlugins401", ListInstalledPlugins401),
      "403": decodeError("ListInstalledPlugins403", ListInstalledPlugins403),
      orElse: unexpectedStatus
    }))
    ),
    "listPluginJobs": (options: Parameters<Punktfunk["listPluginJobs"]>[0]) => HttpClientRequest.get("/api/v1/store/jobs").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListPluginJobs200),
      "401": decodeError("ListPluginJobs401", ListPluginJobs401),
      "403": decodeError("ListPluginJobs403", ListPluginJobs403),
      orElse: unexpectedStatus
    }))
    ),
    "getPluginJob": (id, options: Parameters<Punktfunk["getPluginJob"]>[1]) => __makePathRequest(HttpClientRequest.get, [id], () => "/api/v1/store/jobs/" + __encodePathParam(id) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPluginJob200),
      "401": decodeError("GetPluginJob401", GetPluginJob401),
      "403": decodeError("GetPluginJob403", GetPluginJob403),
      "404": decodeError("GetPluginJob404", GetPluginJob404),
      orElse: unexpectedStatus
    }))
    ))
  ),
    "refreshPluginCatalog": (options: Parameters<Punktfunk["refreshPluginCatalog"]>[0]) => HttpClientRequest.post("/api/v1/store/refresh").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(RefreshPluginCatalog200),
      "401": decodeError("RefreshPluginCatalog401", RefreshPluginCatalog401),
      "403": decodeError("RefreshPluginCatalog403", RefreshPluginCatalog403),
      orElse: unexpectedStatus
    }))
    ),
    "getPluginRuntime": (options: Parameters<Punktfunk["getPluginRuntime"]>[0]) => HttpClientRequest.get("/api/v1/store/runtime").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetPluginRuntime200),
      "401": decodeError("GetPluginRuntime401", GetPluginRuntime401),
      "403": decodeError("GetPluginRuntime403", GetPluginRuntime403),
      orElse: unexpectedStatus
    }))
    ),
    "setPluginRuntime": (options: Parameters<Punktfunk["setPluginRuntime"]>[0]) => HttpClientRequest.post("/api/v1/store/runtime").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(SetPluginRuntime200),
      "400": decodeError("SetPluginRuntime400", SetPluginRuntime400),
      "401": decodeError("SetPluginRuntime401", SetPluginRuntime401),
      "403": decodeError("SetPluginRuntime403", SetPluginRuntime403),
      orElse: unexpectedStatus
    }))
    ),
    "listPluginSources": (options: Parameters<Punktfunk["listPluginSources"]>[0]) => HttpClientRequest.get("/api/v1/store/sources").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ListPluginSources200),
      "401": decodeError("ListPluginSources401", ListPluginSources401),
      "403": decodeError("ListPluginSources403", ListPluginSources403),
      orElse: unexpectedStatus
    }))
    ),
    "putPluginSource": (name, options: Parameters<Punktfunk["putPluginSource"]>[1]) => __makePathRequest(HttpClientRequest.put, [name], () => "/api/v1/store/sources/" + __encodePathParam(name) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "400": decodeError("PutPluginSource400", PutPluginSource400),
      "401": decodeError("PutPluginSource401", PutPluginSource401),
      "403": decodeError("PutPluginSource403", PutPluginSource403),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "deletePluginSource": (name, options: Parameters<Punktfunk["deletePluginSource"]>[1]) => __makePathRequest(HttpClientRequest.delete, [name], () => "/api/v1/store/sources/" + __encodePathParam(name) + "").pipe(
    Effect.flatMap((request) => request.pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "401": decodeError("DeletePluginSource401", DeletePluginSource401),
      "403": decodeError("DeletePluginSource403", DeletePluginSource403),
      "204": () => Effect.void,
      orElse: unexpectedStatus
    }))
    ))
  ),
    "uninstallPlugin": (options: Parameters<Punktfunk["uninstallPlugin"]>[0]) => HttpClientRequest.post("/api/v1/store/uninstall").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(UninstallPlugin202),
      "400": decodeError("UninstallPlugin400", UninstallPlugin400),
      "401": decodeError("UninstallPlugin401", UninstallPlugin401),
      "403": decodeError("UninstallPlugin403", UninstallPlugin403),
      "409": decodeError("UninstallPlugin409", UninstallPlugin409),
      orElse: unexpectedStatus
    }))
    ),
    "applyUpdate": (options: Parameters<Punktfunk["applyUpdate"]>[0]) => HttpClientRequest.post("/api/v1/update/apply").pipe(
      HttpClientRequest.bodyJsonUnsafe(options.payload),
      withResponse(options.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ApplyUpdate202),
      "401": decodeError("ApplyUpdate401", ApplyUpdate401),
      "409": decodeError("ApplyUpdate409", ApplyUpdate409),
      orElse: unexpectedStatus
    }))
    ),
    "forceUpdateCheck": (options: Parameters<Punktfunk["forceUpdateCheck"]>[0]) => HttpClientRequest.post("/api/v1/update/check").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(ForceUpdateCheck200),
      "401": decodeError("ForceUpdateCheck401", ForceUpdateCheck401),
      "409": decodeError("ForceUpdateCheck409", ForceUpdateCheck409),
      "429": decodeError("ForceUpdateCheck429", ForceUpdateCheck429),
      orElse: unexpectedStatus
    }))
    ),
    "getUpdateStatus": (options: Parameters<Punktfunk["getUpdateStatus"]>[0]) => HttpClientRequest.get("/api/v1/update/status").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetUpdateStatus200),
      "401": decodeError("GetUpdateStatus401", GetUpdateStatus401),
      orElse: unexpectedStatus
    }))
    ),
    "getWebTransport": (options: Parameters<Punktfunk["getWebTransport"]>[0]) => HttpClientRequest.get("/api/v1/webtransport").pipe(
      withResponse(options?.config)(HttpClientResponse.matchStatus({
      "2xx": decodeSuccess(GetWebTransport200),
      "404": decodeError("GetWebTransport404", GetWebTransport404),
      orElse: unexpectedStatus
    }))
    )
  }
}

export interface Punktfunk {
  readonly httpClient: HttpClient.HttpClient
  /**
* Per-caller view: platform availability plus whether this caller may invoke each one.
* Admin: everything permitted. Paired cert: power per the device's live Host-power grant,
* `host.update` per its Manage-host grant, `display.next` while the device streams a session
* of its own and may choose its screen, `display.release` per its Manage-host grant.
* `host.update` is listed only while a newer release is out and this install updates in one
* click, `display.release` only while a screen is kept after its stream. Unknown ids still
* render with the server-supplied title.
*/
readonly "listActions": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListActions200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListActions401", typeof ListActions401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListActions200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListActions401", typeof ListActions401.Type>>;
  }
  /**
* Id-only, empty body: nothing in the request reaches the privileged path. Power actions
* answer `202`, end every session (typed HostPower close), wait ~1 s so this response
* flushes, then act; paired-cert callers need Host power and are `409` while another
* device's session is live or a seat host doesn't answer, the admin console never is. One
* power action at a time.
* `host.update` answers `202` and starts the update the host's own check offers, which ends
* every stream when the host restarts; a paired cert needs Manage host and is `409` while
* another device's session is live. Progress and outcome are on `GET /update/status`.
* `display.next` answers `200` with the monitor now streamed and ends nothing; a paired
* cert needs a live session of its own and the Choose-its-screen grant.
* `display.release` answers `200` once every screen kept after its stream is gone and the
* monitors it turned off are back; no stream ends. A paired cert needs Manage host and is
* `409` while that would close a game another device left running.
*/
readonly "invokeAction": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof InvokeAction200.Type | void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InvokeAction401", typeof InvokeAction401.Type> | PunktfunkError<"InvokeAction403", typeof InvokeAction403.Type> | PunktfunkError<"InvokeAction404", typeof InvokeAction404.Type> | PunktfunkError<"InvokeAction409", typeof InvokeAction409.Type> | PunktfunkError<"InvokeAction500", typeof InvokeAction500.Type> | PunktfunkError<"InvokeAction501", typeof InvokeAction501.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof InvokeAction200.Type | void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InvokeAction401", typeof InvokeAction401.Type> | PunktfunkError<"InvokeAction403", typeof InvokeAction403.Type> | PunktfunkError<"InvokeAction404", typeof InvokeAction404.Type> | PunktfunkError<"InvokeAction409", typeof InvokeAction409.Type> | PunktfunkError<"InvokeAction500", typeof InvokeAction500.Type> | PunktfunkError<"InvokeAction501", typeof InvokeAction501.Type>>;
  }
  /**
* Start a device exchange
*/
readonly "postDeviceChallenge": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof PostDeviceChallenge200.Type, Config>, HttpClientError.HttpClientError | SchemaError>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof PostDeviceChallenge200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError>;
  }
  /**
* A device on an older key moves to a stronger one here: the exchange its current key signs
* registers `next_key`.
*/
readonly "postDeviceToken": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof PostDeviceTokenRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof PostDeviceToken200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PostDeviceToken401", typeof PostDeviceToken401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof PostDeviceTokenRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof PostDeviceToken200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PostDeviceToken401", typeof PostDeviceToken401.Type>>;
  }
  /**
* The person lane on a seat host: the session's profile as the box's `profiles.json` in this
* host's trust copy has it. Only that profile, and only on that lane; every other caller gets
* 404.
*/
readonly "getPersonProfile": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPersonProfile200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPersonProfile401", typeof GetPersonProfile401.Type> | PunktfunkError<"GetPersonProfile404", typeof GetPersonProfile404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPersonProfile200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPersonProfile401", typeof GetPersonProfile401.Type> | PunktfunkError<"GetPersonProfile404", typeof GetPersonProfile404.Type>>;
  }
  /**
* As `GET /profiles/{id}/avatar`, for the person session's own profile alone, from this seat
* host's trust copy.
*/
readonly "getPersonAvatar": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetPersonAvatarParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<Uint8Array | void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPersonAvatar401", typeof GetPersonAvatar401.Type> | PunktfunkError<"GetPersonAvatar404", typeof GetPersonAvatar404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetPersonAvatarParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<Uint8Array | void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPersonAvatar401", typeof GetPersonAvatar401.Type> | PunktfunkError<"GetPersonAvatar404", typeof GetPersonAvatar404.Type>>;
  }
  /**
* As `GET /profiles/{id}/avatar`, for the person session's own profile alone, from this seat
* host's trust copy.
*/
readonly "getPersonAvatarStream": (options: { readonly params?: typeof GetPersonAvatarParams.Encoded | undefined } | undefined) => Stream.Stream<Uint8Array, HttpClientError.HttpClientError>
  /**
* On a seat host, from loopback, with its admin token: trade the one-time ticket
* `ctl console-url` wrote into the page it opened for a session token. The console sends it
* through the box's seat proxy. The ticket is signed with this host's person token, at most
* 60 s old, used once, and for this host's own profile. Every other host refuses it. After ten
* refused tickets in a minute a refused one answers 429; a good one still opens.
*/
readonly "openPersonSession": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof OpenPersonSessionRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof OpenPersonSession200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"OpenPersonSession401", typeof OpenPersonSession401.Type> | PunktfunkError<"OpenPersonSession429", typeof OpenPersonSession429.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof OpenPersonSessionRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof OpenPersonSession200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"OpenPersonSession401", typeof OpenPersonSession401.Type> | PunktfunkError<"OpenPersonSession429", typeof OpenPersonSession429.Type>>;
  }
  /**
* From loopback, the session's own token as the bearer. Answers the same whether it was live.
*/
readonly "closePersonSession": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClosePersonSession401", typeof ClosePersonSession401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClosePersonSession401", typeof ClosePersonSession401.Type>>;
  }
  /**
* Admin lane, on a seat host: whether `token` is a live person session here, and for which
* profile. The box asks before it takes a person session's word for that profile.
*/
readonly "verifyPersonSession": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof VerifyPersonSessionRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof VerifyPersonSession200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"VerifyPersonSession401", typeof VerifyPersonSession401.Type> | PunktfunkError<"VerifyPersonSession404", typeof VerifyPersonSession404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof VerifyPersonSessionRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof VerifyPersonSession200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"VerifyPersonSession401", typeof VerifyPersonSession401.Type> | PunktfunkError<"VerifyPersonSession404", typeof VerifyPersonSession404.Type>>;
  }
  /**
* List uploaded client log bundles
*/
readonly "clientLogsList": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ClientLogsList200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsList401", typeof ClientLogsList401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ClientLogsList200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsList401", typeof ClientLogsList401.Type>>;
  }
  /**
* A paired device posts plain text under its streaming cert — no bearer. Cap 1 MiB, newest
* few per device kept. Write-only: uploading grants no read.
*/
readonly "clientLogsUpload": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ClientLogsUpload201.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsUpload400", typeof ClientLogsUpload400.Type> | PunktfunkError<"ClientLogsUpload403", typeof ClientLogsUpload403.Type> | PunktfunkError<"ClientLogsUpload413", typeof ClientLogsUpload413.Type> | PunktfunkError<"ClientLogsUpload422", typeof ClientLogsUpload422.Type> | PunktfunkError<"ClientLogsUpload500", typeof ClientLogsUpload500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ClientLogsUpload201.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsUpload400", typeof ClientLogsUpload400.Type> | PunktfunkError<"ClientLogsUpload403", typeof ClientLogsUpload403.Type> | PunktfunkError<"ClientLogsUpload413", typeof ClientLogsUpload413.Type> | PunktfunkError<"ClientLogsUpload422", typeof ClientLogsUpload422.Type> | PunktfunkError<"ClientLogsUpload500", typeof ClientLogsUpload500.Type>>;
  }
  /**
* Download a client log bundle
*/
readonly "clientLogsGet": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsGet401", typeof ClientLogsGet401.Type> | PunktfunkError<"ClientLogsGet404", typeof ClientLogsGet404.Type> | PunktfunkError<"ClientLogsGet500", typeof ClientLogsGet500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsGet401", typeof ClientLogsGet401.Type> | PunktfunkError<"ClientLogsGet404", typeof ClientLogsGet404.Type> | PunktfunkError<"ClientLogsGet500", typeof ClientLogsGet500.Type>>;
  }
  /**
* `404` if there is no such bundle.
*/
readonly "clientLogsDelete": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsDelete401", typeof ClientLogsDelete401.Type> | PunktfunkError<"ClientLogsDelete404", typeof ClientLogsDelete404.Type> | PunktfunkError<"ClientLogsDelete500", typeof ClientLogsDelete500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClientLogsDelete401", typeof ClientLogsDelete401.Type> | PunktfunkError<"ClientLogsDelete404", typeof ClientLogsDelete404.Type> | PunktfunkError<"ClientLogsDelete500", typeof ClientLogsDelete500.Type>>;
  }
  /**
* List paired clients
*/
readonly "listPairedClients": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListPairedClients200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPairedClients401", typeof ListPairedClients401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListPairedClients200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPairedClients401", typeof ListPairedClients401.Type>>;
  }
  /**
* Collection form of [`unpair_client`]: one persisted write, same revocation across the
* set. Idempotent, so 200 rather than 204/404 — an already-empty store still satisfies
* "unpair everything", and the body says whether that was three devices or none.
*/
readonly "unpairAllClients": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UnpairAllClients200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairAllClients401", typeof UnpairAllClients401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof UnpairAllClients200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairAllClients401", typeof UnpairAllClients401.Type>>;
  }
  /**
* Persisted. A live GameStream session owned by this certificate is ended
* (TERMINATION+disconnect). Removing the last pairing closes the ENet control port.
* nvhttp TLS still completes a handshake with any well-formed client cert — authorization
* is per-request via the paired-fingerprint check.
*/
readonly "unpairClient": {
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairClient400", typeof UnpairClient400.Type> | PunktfunkError<"UnpairClient401", typeof UnpairClient401.Type> | PunktfunkError<"UnpairClient404", typeof UnpairClient404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairClient400", typeof UnpairClient400.Type> | PunktfunkError<"UnpairClient401", typeof UnpairClient401.Type> | PunktfunkError<"UnpairClient404", typeof UnpairClient404.Type>>;
  }
  /**
* Cosmetic: no certificate, no trust change. Stored beside the pairing store; unpairing
* the device forgets it.
*/
readonly "renameClient": {
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly payload: typeof RenameClientRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof RenameClient200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RenameClient400", typeof RenameClient400.Type> | PunktfunkError<"RenameClient401", typeof RenameClient401.Type> | PunktfunkError<"RenameClient404", typeof RenameClient404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly payload: typeof RenameClientRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof RenameClient200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RenameClient400", typeof RenameClient400.Type> | PunktfunkError<"RenameClient401", typeof RenameClient401.Type> | PunktfunkError<"RenameClient404", typeof RenameClient404.Type>>;
  }
  /**
* Each row carries availability and whether `Auto` resolves to it. Clients pass
* `id` to `--compositor` or `PUNKTFUNK_COMPOSITOR_*`.
*/
readonly "listCompositors": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListCompositors200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListCompositors401", typeof ListCompositors401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListCompositors200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListCompositors401", typeof ListCompositors401.Type>>;
  }
  /**
* Probes run at startup and on `POST /diagnostics/refresh`.
*/
readonly "getDiagnostics": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetDiagnostics200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDiagnostics401", typeof GetDiagnostics401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetDiagnostics200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDiagnostics401", typeof GetDiagnostics401.Type>>;
  }
  /**
* One zip to attach to a bug report, under 10 MB: the host's debug log, its log files and the
* system's, gamescope's, the logs the device sent since the session began, the session's
* bitrate record and performance recording, the checks and the settings. `about.txt` in it says
* what was cut or unreadable. The file names devices, addresses and games.
* 
* `session` is an `id` from `GET /session/last`. Without one the zip is about the host, with the
* log of each seat that runs. `seat` is the profile whose seat host the session ran on, for an
* `id` from that host's own list.
*/
readonly "exportDiagnostics": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof ExportDiagnosticsParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<Uint8Array, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ExportDiagnostics401", typeof ExportDiagnostics401.Type> | PunktfunkError<"ExportDiagnostics404", typeof ExportDiagnostics404.Type> | PunktfunkError<"ExportDiagnostics409", typeof ExportDiagnostics409.Type> | PunktfunkError<"ExportDiagnostics500", typeof ExportDiagnostics500.Type> | PunktfunkError<"ExportDiagnostics502", typeof ExportDiagnostics502.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof ExportDiagnosticsParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<Uint8Array, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ExportDiagnostics401", typeof ExportDiagnostics401.Type> | PunktfunkError<"ExportDiagnostics404", typeof ExportDiagnostics404.Type> | PunktfunkError<"ExportDiagnostics409", typeof ExportDiagnostics409.Type> | PunktfunkError<"ExportDiagnostics500", typeof ExportDiagnostics500.Type> | PunktfunkError<"ExportDiagnostics502", typeof ExportDiagnostics502.Type>>;
  }
  /**
* One zip to attach to a bug report, under 10 MB: the host's debug log, its log files and the
* system's, gamescope's, the logs the device sent since the session began, the session's
* bitrate record and performance recording, the checks and the settings. `about.txt` in it says
* what was cut or unreadable. The file names devices, addresses and games.
* 
* `session` is an `id` from `GET /session/last`. Without one the zip is about the host, with the
* log of each seat that runs. `seat` is the profile whose seat host the session ran on, for an
* `id` from that host's own list.
*/
readonly "exportDiagnosticsStream": (options: { readonly params?: typeof ExportDiagnosticsParams.Encoded | undefined } | undefined) => Stream.Stream<Uint8Array, HttpClientError.HttpClientError>
  /**
* Returns the new report. Poll GET; membership and udev rules only change
* after the operator changes them.
*/
readonly "refreshDiagnostics": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof RefreshDiagnostics200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RefreshDiagnostics401", typeof RefreshDiagnostics401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof RefreshDiagnostics200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RefreshDiagnostics401", typeof RefreshDiagnostics401.Type>>;
  }
  /**
* Absent fields follow the host policy; an unknown device answers with an empty
* overlay rather than 404 — "follows host" is a real answer, not a missing one.
*/
readonly "getDisplayClient": {
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetDisplayClient200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayClient401", typeof GetDisplayClient401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetDisplayClient200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayClient401", typeof GetDisplayClient401.Type>>;
  }
  /**
* The operator writes the WHOLE overlay: a field absent from the body stops being pinned and
* the device follows the host again. An overlay that pins nothing is dropped, which is the
* same as `DELETE`. A paired device writes its pick on its own row while its access holds
* `GRANT_DISPLAY` (`0x100`): `screen` alone, keeping the row's `topology`, or `screen` with
* `topology` (`extend`, `primary` or `exclusive`). A monitor drops the row's topology, and a
* null screen clears the device's pick. Its other fields stay, and it is answered 204.
* `set_by` records who last wrote the pick; the operator's write keeps it while the row's
* screen and topology are unchanged.
*/
readonly "setDisplayClient": {
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly payload: typeof SetDisplayClientRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetDisplayClient200.Type | void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDisplayClient400", typeof SetDisplayClient400.Type> | PunktfunkError<"SetDisplayClient401", typeof SetDisplayClient401.Type> | PunktfunkError<"SetDisplayClient403", typeof SetDisplayClient403.Type> | PunktfunkError<"SetDisplayClient422", typeof SetDisplayClient422.Type> | PunktfunkError<"SetDisplayClient500", typeof SetDisplayClient500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly payload: typeof SetDisplayClientRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetDisplayClient200.Type | void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDisplayClient400", typeof SetDisplayClient400.Type> | PunktfunkError<"SetDisplayClient401", typeof SetDisplayClient401.Type> | PunktfunkError<"SetDisplayClient403", typeof SetDisplayClient403.Type> | PunktfunkError<"SetDisplayClient422", typeof SetDisplayClient422.Type> | PunktfunkError<"SetDisplayClient500", typeof SetDisplayClient500.Type>>;
  }
  /**
* Make one device follow the host again
*/
readonly "deleteDisplayClient": {
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof DeleteDisplayClient200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteDisplayClient401", typeof DeleteDisplayClient401.Type> | PunktfunkError<"DeleteDisplayClient500", typeof DeleteDisplayClient500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof DeleteDisplayClient200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteDisplayClient401", typeof DeleteDisplayClient401.Type> | PunktfunkError<"DeleteDisplayClient500", typeof DeleteDisplayClient500.Type>>;
  }
  /**
* Persist per-identity-slot `(x, y)` offsets and switch the layout to manual. Screens move at
* once, on Windows and on a Linux desktop whose displays the host places; macOS places its own
* displays and takes no layout. Locks current effective behavior into explicit fields so
* arranging never silently changes keep-alive/topology/conflict/identity. See
* `design/display-management.md`.
*/
readonly "setDisplayLayout": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDisplayLayoutRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetDisplayLayout200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDisplayLayout401", typeof SetDisplayLayout401.Type> | PunktfunkError<"SetDisplayLayout500", typeof SetDisplayLayout500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDisplayLayoutRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetDisplayLayout200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDisplayLayout401", typeof SetDisplayLayout401.Type> | PunktfunkError<"SetDisplayLayout500", typeof SetDisplayLayout500.Type>>;
  }
  /**
* Heads this host has, for a capture-pin picker. Read-only; does not create, move, or disable.
* Managed virtual displays are `/display/state`. See `design/per-monitor-portal-capture.md`.
*/
readonly "getDisplayMonitors": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetDisplayMonitors200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayMonitors401", typeof GetDisplayMonitors401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetDisplayMonitors200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayMonitors401", typeof GetDisplayMonitors401.Type>>;
  }
  /**
* Named field-bundles in `display-presets.json`. Also on `GET /display/settings` as `custom_presets`.
*/
readonly "listCustomPresets": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListCustomPresets200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListCustomPresets401", typeof ListCustomPresets401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListCustomPresets200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListCustomPresets401", typeof ListCustomPresets401.Type>>;
  }
  /**
* Named bundle of the display-behavior axes. Host assigns a stable id in the body. Apply with
* `PUT /display/settings` carrying a `Custom` policy of its `fields` — no separate apply route.
*/
readonly "createCustomPreset": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateCustomPresetRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof CreateCustomPreset201.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateCustomPreset400", typeof CreateCustomPreset400.Type> | PunktfunkError<"CreateCustomPreset401", typeof CreateCustomPreset401.Type> | PunktfunkError<"CreateCustomPreset500", typeof CreateCustomPreset500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateCustomPresetRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof CreateCustomPreset201.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateCustomPreset400", typeof CreateCustomPreset400.Type> | PunktfunkError<"CreateCustomPreset401", typeof CreateCustomPreset401.Type> | PunktfunkError<"CreateCustomPreset500", typeof CreateCustomPreset500.Type>>;
  }
  /**
* Update a custom preset
*/
readonly "updateCustomPreset": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof UpdateCustomPresetRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UpdateCustomPreset200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateCustomPreset400", typeof UpdateCustomPreset400.Type> | PunktfunkError<"UpdateCustomPreset401", typeof UpdateCustomPreset401.Type> | PunktfunkError<"UpdateCustomPreset404", typeof UpdateCustomPreset404.Type> | PunktfunkError<"UpdateCustomPreset500", typeof UpdateCustomPreset500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof UpdateCustomPresetRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof UpdateCustomPreset200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateCustomPreset400", typeof UpdateCustomPreset400.Type> | PunktfunkError<"UpdateCustomPreset401", typeof UpdateCustomPreset401.Type> | PunktfunkError<"UpdateCustomPreset404", typeof UpdateCustomPreset404.Type> | PunktfunkError<"UpdateCustomPreset500", typeof UpdateCustomPreset500.Type>>;
  }
  /**
* Removes it from the catalog. The active policy is untouched — catalog and
* `display-settings.json` are decoupled.
*/
readonly "deleteCustomPreset": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteCustomPreset401", typeof DeleteCustomPreset401.Type> | PunktfunkError<"DeleteCustomPreset404", typeof DeleteCustomPreset404.Type> | PunktfunkError<"DeleteCustomPreset500", typeof DeleteCustomPreset500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteCustomPreset401", typeof DeleteCustomPreset401.Type> | PunktfunkError<"DeleteCustomPreset404", typeof DeleteCustomPreset404.Type> | PunktfunkError<"DeleteCustomPreset500", typeof DeleteCustomPreset500.Type>>;
  }
  /**
* Tear down lingering/pinned displays now. `slot` releases one; omit to release all.
* Active (streaming) displays are never torn down here — that is session control.
*/
readonly "releaseDisplay": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ReleaseDisplayRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ReleaseDisplay200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReleaseDisplay401", typeof ReleaseDisplay401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ReleaseDisplayRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ReleaseDisplay200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReleaseDisplay401", typeof ReleaseDisplay401.Type>>;
  }
  /**
* Stored policy, preset expansions, and which options this build enforces.
* See `design/display-management.md`.
*/
readonly "getDisplaySettings": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetDisplaySettings200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplaySettings401", typeof GetDisplaySettings401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetDisplaySettings200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplaySettings401", typeof GetDisplaySettings401.Type>>;
  }
  /**
* Persists (validated + clamped). Applies on the next connect/teardown; a running session keeps
* the display it opened on. `keep_alive: forever` pins until `POST /display/release`. Switching
* the layout from manual to automatic arranges the screens again at once, on Windows and on a
* Linux desktop whose displays the host places. macOS places its own displays.
*/
readonly "setDisplaySettings": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDisplaySettingsRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetDisplaySettings200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDisplaySettings400", typeof SetDisplaySettings400.Type> | PunktfunkError<"SetDisplaySettings401", typeof SetDisplaySettings401.Type> | PunktfunkError<"SetDisplaySettings500", typeof SetDisplaySettings500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDisplaySettingsRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetDisplaySettings200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDisplaySettings400", typeof SetDisplaySettings400.Type> | PunktfunkError<"SetDisplaySettings401", typeof SetDisplaySettings401.Type> | PunktfunkError<"SetDisplaySettings500", typeof SetDisplaySettings500.Type>>;
  }
  /**
* Active (streaming), lingering (countdown to teardown), or pinned. `shared_screen` is what a
* device invited to share the screen gets if it connects now.
* See `design/display-management.md`.
*/
readonly "getDisplayState": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetDisplayState200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayState401", typeof GetDisplayState401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetDisplayState200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayState401", typeof GetDisplayState401.Type>>;
  }
  /**
* The device's own screen, then each of the host's monitors with the device streaming it
* now. A paired device also reads what it is set to and whether it may choose. A host with no
* mirror backend lists its own screen alone. `role` names the roles its own screen takes on
* the desk.
*/
readonly "getDisplayTargets": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetDisplayTargets200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayTargets401", typeof GetDisplayTargets401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetDisplayTargets200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDisplayTargets401", typeof GetDisplayTargets401.Type>>;
  }
  /**
* Every title downloading, queued, paused, or finished in the last ten minutes, live ones
* first, with speed and time left while downloading.
*/
readonly "getDownloads": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetDownloads200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDownloads401", typeof GetDownloads401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetDownloads200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetDownloads401", typeof GetDownloads401.Type>>;
  }
  /**
* Every catalog entry: whether this OS can install it, what hermir installed, and the copies
* the user installed. A plugin may read this to find a managed copy's program.
*/
readonly "getEmulators": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetEmulators200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulators401", typeof GetEmulators401.Type> | PunktfunkError<"GetEmulators500", typeof GetEmulators500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetEmulators200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulators401", typeof GetEmulators401.Type> | PunktfunkError<"GetEmulators500", typeof GetEmulators500.Type>>;
  }
  /**
* Every platform (names, aliases, extensions, folder shape) and every emulator as a library
* sees it: what it plays, whether this OS installs it, which platforms take saves, add-ons and
* firmware. The facts a plugin needs to list games and pick an emulator.
*/
readonly "getEmulatorRegistry": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetEmulatorRegistry200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulatorRegistry401", typeof GetEmulatorRegistry401.Type> | PunktfunkError<"GetEmulatorRegistry500", typeof GetEmulatorRegistry500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetEmulatorRegistry200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulatorRegistry401", typeof GetEmulatorRegistry401.Type> | PunktfunkError<"GetEmulatorRegistry500", typeof GetEmulatorRegistry500.Type>>;
  }
  /**
* Points the host at a copy of the caller's own, one no rule finds (a portable build unpacked
* anywhere), so it is listed and launched like any other; `forget` drops it again. The
* operator's lane, and a seat's person on their seat host. On a person's own account only that
* person adopts one: anyone else's copy would run as them.
*/
readonly "adoptEmulator": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof AdoptEmulatorRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof AdoptEmulator200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"AdoptEmulator400", typeof AdoptEmulator400.Type> | PunktfunkError<"AdoptEmulator401", typeof AdoptEmulator401.Type> | PunktfunkError<"AdoptEmulator403", typeof AdoptEmulator403.Type> | PunktfunkError<"AdoptEmulator404", typeof AdoptEmulator404.Type> | PunktfunkError<"AdoptEmulator409", typeof AdoptEmulator409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof AdoptEmulatorRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof AdoptEmulator200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"AdoptEmulator400", typeof AdoptEmulator400.Type> | PunktfunkError<"AdoptEmulator401", typeof AdoptEmulator401.Type> | PunktfunkError<"AdoptEmulator403", typeof AdoptEmulator403.Type> | PunktfunkError<"AdoptEmulator404", typeof AdoptEmulator404.Type> | PunktfunkError<"AdoptEmulator409", typeof AdoptEmulator409.Type>>;
  }
  /**
* Hands the files to the best copy of the emulator the way it takes them: a folder it scans,
* its own installer, or a registration file. One step per file. An emulator with no way says
* why. A Windows seat host takes it from the operator alone.
*/
readonly "installEmulatorContent": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof InstallEmulatorContentRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof InstallEmulatorContent200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallEmulatorContent400", typeof InstallEmulatorContent400.Type> | PunktfunkError<"InstallEmulatorContent401", typeof InstallEmulatorContent401.Type> | PunktfunkError<"InstallEmulatorContent403", typeof InstallEmulatorContent403.Type> | PunktfunkError<"InstallEmulatorContent404", typeof InstallEmulatorContent404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof InstallEmulatorContentRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof InstallEmulatorContent200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallEmulatorContent400", typeof InstallEmulatorContent400.Type> | PunktfunkError<"InstallEmulatorContent401", typeof InstallEmulatorContent401.Type> | PunktfunkError<"InstallEmulatorContent403", typeof InstallEmulatorContent403.Type> | PunktfunkError<"InstallEmulatorContent404", typeof InstallEmulatorContent404.Type>>;
  }
  /**
* Whether the best copy of the emulator has the platform's firmware, each file hashed against
* the good dumps the catalog knows. `null` when the platform needs none. With `profile`, that
* seat's copy; a Linux seat answers once its host has checked it at a launch.
*/
readonly "getEmulatorFirmware": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params: typeof GetEmulatorFirmwareParams.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetEmulatorFirmware200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulatorFirmware400", typeof GetEmulatorFirmware400.Type> | PunktfunkError<"GetEmulatorFirmware401", typeof GetEmulatorFirmware401.Type> | PunktfunkError<"GetEmulatorFirmware404", typeof GetEmulatorFirmware404.Type> | PunktfunkError<"GetEmulatorFirmware409", typeof GetEmulatorFirmware409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params: typeof GetEmulatorFirmwareParams.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof GetEmulatorFirmware200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulatorFirmware400", typeof GetEmulatorFirmware400.Type> | PunktfunkError<"GetEmulatorFirmware401", typeof GetEmulatorFirmware401.Type> | PunktfunkError<"GetEmulatorFirmware404", typeof GetEmulatorFirmware404.Type> | PunktfunkError<"GetEmulatorFirmware409", typeof GetEmulatorFirmware409.Type>>;
  }
  /**
* Fetches the emulator through its own release channel (Flatpak on Linux, the official
* portable build on Windows), verifies it, and places it under the host's emulator prefix.
* Reinstalls an existing copy. An install that takes longer than a few seconds answers 202 and
* runs on: the emulator's row in the list shows it, then its failure if it has one. Admin lane
* only.
*/
readonly "installEmulator": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof InstallEmulator200.Type | void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallEmulator400", typeof InstallEmulator400.Type> | PunktfunkError<"InstallEmulator401", typeof InstallEmulator401.Type> | PunktfunkError<"InstallEmulator403", typeof InstallEmulator403.Type> | PunktfunkError<"InstallEmulator404", typeof InstallEmulator404.Type> | PunktfunkError<"InstallEmulator409", typeof InstallEmulator409.Type> | PunktfunkError<"InstallEmulator500", typeof InstallEmulator500.Type> | PunktfunkError<"InstallEmulator502", typeof InstallEmulator502.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof InstallEmulator200.Type | void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallEmulator400", typeof InstallEmulator400.Type> | PunktfunkError<"InstallEmulator401", typeof InstallEmulator401.Type> | PunktfunkError<"InstallEmulator403", typeof InstallEmulator403.Type> | PunktfunkError<"InstallEmulator404", typeof InstallEmulator404.Type> | PunktfunkError<"InstallEmulator409", typeof InstallEmulator409.Type> | PunktfunkError<"InstallEmulator500", typeof InstallEmulator500.Type> | PunktfunkError<"InstallEmulator502", typeof InstallEmulator502.Type>>;
  }
  /**
* Every copy of the emulator on this host answers its first-run questions (a setup wizard, a
* welcome box) the way clicking through would, gets the platform's firmware — copied into
* its firmware folder, or installed by the emulator itself — and has this session's pads
* bound in seat order, which the host undoes when the game exits. Idempotent; each step says
* what it did, and a platform still missing its firmware says so. A Windows seat host takes it
* from the operator alone.
*/
readonly "prepareEmulator": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof PrepareEmulatorRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof PrepareEmulator200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PrepareEmulator400", typeof PrepareEmulator400.Type> | PunktfunkError<"PrepareEmulator401", typeof PrepareEmulator401.Type> | PunktfunkError<"PrepareEmulator403", typeof PrepareEmulator403.Type> | PunktfunkError<"PrepareEmulator404", typeof PrepareEmulator404.Type> | PunktfunkError<"PrepareEmulator500", typeof PrepareEmulator500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof PrepareEmulatorRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof PrepareEmulator200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PrepareEmulator400", typeof PrepareEmulator400.Type> | PunktfunkError<"PrepareEmulator401", typeof PrepareEmulator401.Type> | PunktfunkError<"PrepareEmulator403", typeof PrepareEmulator403.Type> | PunktfunkError<"PrepareEmulator404", typeof PrepareEmulator404.Type> | PunktfunkError<"PrepareEmulator500", typeof PrepareEmulator500.Type>>;
  }
  /**
* Takes the release's files away and keeps the emulator's own data unless `purge` is set.
* A Flatpak is uninstalled. Grants on its folder stay until the operator forgets them. A
* removal that takes longer than a few seconds answers 202 and runs on: the emulator's row in
* the list shows it, then its failure if it has one.
*/
readonly "removeEmulator": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof RemoveEmulatorRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RemoveEmulator401", typeof RemoveEmulator401.Type> | PunktfunkError<"RemoveEmulator403", typeof RemoveEmulator403.Type> | PunktfunkError<"RemoveEmulator404", typeof RemoveEmulator404.Type> | PunktfunkError<"RemoveEmulator409", typeof RemoveEmulator409.Type> | PunktfunkError<"RemoveEmulator500", typeof RemoveEmulator500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof RemoveEmulatorRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RemoveEmulator401", typeof RemoveEmulator401.Type> | PunktfunkError<"RemoveEmulator403", typeof RemoveEmulator403.Type> | PunktfunkError<"RemoveEmulator404", typeof RemoveEmulator404.Type> | PunktfunkError<"RemoveEmulator409", typeof RemoveEmulator409.Type> | PunktfunkError<"RemoveEmulator500", typeof RemoveEmulator500.Type>>;
  }
  /**
* The save units of the platform on the best copy of the emulator: name, kind, size and a
* stamp that changes with the save. A plugin needs the operator's save grant. With `profile`,
* that seat's units; a Linux seat's are what its host exported at its last launch or exit. A
* Windows seat host lists them for the operator alone.
*/
readonly "getEmulatorSaves": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params: typeof GetEmulatorSavesParams.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetEmulatorSaves200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulatorSaves400", typeof GetEmulatorSaves400.Type> | PunktfunkError<"GetEmulatorSaves401", typeof GetEmulatorSaves401.Type> | PunktfunkError<"GetEmulatorSaves403", typeof GetEmulatorSaves403.Type> | PunktfunkError<"GetEmulatorSaves404", typeof GetEmulatorSaves404.Type> | PunktfunkError<"GetEmulatorSaves409", typeof GetEmulatorSaves409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params: typeof GetEmulatorSavesParams.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof GetEmulatorSaves200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetEmulatorSaves400", typeof GetEmulatorSaves400.Type> | PunktfunkError<"GetEmulatorSaves401", typeof GetEmulatorSaves401.Type> | PunktfunkError<"GetEmulatorSaves403", typeof GetEmulatorSaves403.Type> | PunktfunkError<"GetEmulatorSaves404", typeof GetEmulatorSaves404.Type> | PunktfunkError<"GetEmulatorSaves409", typeof GetEmulatorSaves409.Type>>;
  }
  /**
* Writes each named unit into `dir`: the save file, or a tar of a save folder with nothing in
* its headers that differs between machines. A plugin's `dir` is inside its own state folder.
* With `profile`, that seat's units; a Linux seat's files are its host's last export, and a
* unit it didn't export is left out. A Windows seat host takes it from the operator alone.
*/
readonly "exportEmulatorSaves": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof ExportEmulatorSavesParams.Encoded | undefined; readonly payload: typeof ExportEmulatorSavesRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ExportEmulatorSaves200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ExportEmulatorSaves400", typeof ExportEmulatorSaves400.Type> | PunktfunkError<"ExportEmulatorSaves401", typeof ExportEmulatorSaves401.Type> | PunktfunkError<"ExportEmulatorSaves403", typeof ExportEmulatorSaves403.Type> | PunktfunkError<"ExportEmulatorSaves404", typeof ExportEmulatorSaves404.Type> | PunktfunkError<"ExportEmulatorSaves409", typeof ExportEmulatorSaves409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof ExportEmulatorSavesParams.Encoded | undefined; readonly payload: typeof ExportEmulatorSavesRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ExportEmulatorSaves200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ExportEmulatorSaves400", typeof ExportEmulatorSaves400.Type> | PunktfunkError<"ExportEmulatorSaves401", typeof ExportEmulatorSaves401.Type> | PunktfunkError<"ExportEmulatorSaves403", typeof ExportEmulatorSaves403.Type> | PunktfunkError<"ExportEmulatorSaves404", typeof ExportEmulatorSaves404.Type> | PunktfunkError<"ExportEmulatorSaves409", typeof ExportEmulatorSaves409.Type>>;
  }
  /**
* Each unit goes where the emulator keeps it, in the first of its kinds with a place for its
* name; what was there is kept in hermir's save backups. A unit with no place yet is a step
* that says so. A plugin's files are inside its own state folder. With `profile`, into that
* seat's copies; a Linux seat's host puts each back before its next game starts, and the step
* says so. A Windows seat host takes it from the operator alone.
*/
readonly "importEmulatorSaves": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof ImportEmulatorSavesParams.Encoded | undefined; readonly payload: typeof ImportEmulatorSavesRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ImportEmulatorSaves200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ImportEmulatorSaves400", typeof ImportEmulatorSaves400.Type> | PunktfunkError<"ImportEmulatorSaves401", typeof ImportEmulatorSaves401.Type> | PunktfunkError<"ImportEmulatorSaves403", typeof ImportEmulatorSaves403.Type> | PunktfunkError<"ImportEmulatorSaves404", typeof ImportEmulatorSaves404.Type> | PunktfunkError<"ImportEmulatorSaves409", typeof ImportEmulatorSaves409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof ImportEmulatorSavesParams.Encoded | undefined; readonly payload: typeof ImportEmulatorSavesRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ImportEmulatorSaves200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ImportEmulatorSaves400", typeof ImportEmulatorSaves400.Type> | PunktfunkError<"ImportEmulatorSaves401", typeof ImportEmulatorSaves401.Type> | PunktfunkError<"ImportEmulatorSaves403", typeof ImportEmulatorSaves403.Type> | PunktfunkError<"ImportEmulatorSaves404", typeof ImportEmulatorSaves404.Type> | PunktfunkError<"ImportEmulatorSaves409", typeof ImportEmulatorSaves409.Type>>;
  }
  /**
* `id:` is `seq`, `event:` is kind, `data:` is HostEvent JSON. Resume with `Last-Event-ID`
* or `?since=`; `event: dropped` means the ring no longer has that cursor — resync from REST.
* `event: live` follows the catch-up; frames after it happened after you connected.
*/
readonly "streamEvents": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StreamEventsParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StreamEvents401", typeof StreamEvents401.Type> | PunktfunkError<"StreamEvents503", typeof StreamEvents503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StreamEventsParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StreamEvents401", typeof StreamEvents401.Type> | PunktfunkError<"StreamEvents503", typeof StreamEvents503.Type>>;
  }
  /**
* `id:` is `seq`, `event:` is kind, `data:` is HostEvent JSON. Resume with `Last-Event-ID`
* or `?since=`; `event: dropped` means the ring no longer has that cursor — resync from REST.
* `event: live` follows the catch-up; frames after it happened after you connected.
*/
readonly "streamEventsSse": (options: { readonly params?: typeof StreamEventsParams.Encoded | undefined } | undefined) => Stream.Stream<{ readonly event: string; readonly id: string | undefined; readonly data: typeof StreamEvents200Sse.Type }, HttpClientError.HttpClientError | SchemaError | Sse.Retry | Sse.SseError, typeof StreamEvents200Sse.DecodingServices>
  /**
* The door pairs and places, so `pairing.*`, `access.*`, `invite.*`, `host.*`, `action.*` and
* `update.*` happen there; this host's hooks run on them from here. `invite_knocks` alone, with
* no event, updates what this host's status icon shows. A seat's `game.*` keeps its `seat`:
* this host's plugins hear it, its hooks don't, and a `game.launching` with a `hold` answers
* once the plugins that hold the stage are done. Admin lane only: the door holds this host's
* token. The event joins this host's bus as new.
*/
readonly "relayEvent": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof RelayEventRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RelayEvent400", typeof RelayEvent400.Type> | PunktfunkError<"RelayEvent401", typeof RelayEvent401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof RelayEventRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RelayEvent400", typeof RelayEvent400.Type> | PunktfunkError<"RelayEvent401", typeof RelayEvent401.Type>>;
  }
  /**
* Ends games nobody is streaming: those waiting out the reconnect window and launches left
* running after their session ended (`detached` in `GET /status`). With `streaming`, also ends
* games still on a live session; the session itself stays up (`DELETE /session` plus
* `game_on_session_end`). A game still streaming in a gamescope of its own ends only if its
* session leaves within 10 seconds. `app_id` narrows it to one title. A game this host started
* on its own screen (`local`) ends only when `app_id` names it. A paired device ends only games
* it launched, and a `local` game when it holds the launch grant and calls from this device.
*/
readonly "endGame": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof EndGameRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof EndGame200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"EndGame401", typeof EndGame401.Type> | PunktfunkError<"EndGame403", typeof EndGame403.Type> | PunktfunkError<"EndGame409", typeof EndGame409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof EndGameRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof EndGame200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"EndGame401", typeof EndGame401.Type> | PunktfunkError<"EndGame403", typeof EndGame403.Type> | PunktfunkError<"EndGame409", typeof EndGame409.Type>>;
  }
  /**
* `punktfunk-host play` calls this from inside the Steam entry a title was synced as, with
* Steam's game id for that entry and the pad filter Steam set for it. The host finds the title
* in its Steam map and claims it for its own screen, then runs the download wait, the launch
* hold and emulator prepare with the pads that filter leaves, and answers the command to run
* and a token to report on. A title the host already runs answers `running`: start nothing, and
* wait until `GET /status` no longer lists it. Admin lane only.
*/
readonly "handOffGame": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof HandOffGameRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof HandOffGame200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"HandOffGame401", typeof HandOffGame401.Type> | PunktfunkError<"HandOffGame404", typeof HandOffGame404.Type> | PunktfunkError<"HandOffGame409", typeof HandOffGame409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof HandOffGameRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof HandOffGame200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"HandOffGame401", typeof HandOffGame401.Type> | PunktfunkError<"HandOffGame404", typeof HandOffGame404.Type> | PunktfunkError<"HandOffGame409", typeof HandOffGame409.Type>>;
  }
  /**
* `play` reports `started` once, with the process id of the game; the host watches that
* process only if it is its own user's and started after the handoff. Then `exited` once, with
* the exit code. Sent without `started`, `exited` says nothing started. A token nobody reported
* a start on within 10 minutes is dropped. Admin lane only.
*/
readonly "reportHandoff": {
    <Config extends OperationConfig | undefined = undefined>(token: string, options: { readonly payload: typeof ReportHandoffRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportHandoff401", typeof ReportHandoff401.Type> | PunktfunkError<"ReportHandoff404", typeof ReportHandoff404.Type> | PunktfunkError<"ReportHandoff409", typeof ReportHandoff409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(token: string, options: { readonly payload: typeof ReportHandoffRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportHandoff401", typeof ReportHandoff401.Type> | PunktfunkError<"ReportHandoff404", typeof ReportHandoff404.Type> | PunktfunkError<"ReportHandoff409", typeof ReportHandoff409.Type>>;
  }
  /**
* A made seat (or any Windows seat) relays launch holds to the box's plugins, so its
* `game.launching` carries a `hold` token and the launch waits, up to the longest plugin hold
* plus 10 s, for the host with the plugins to call this once they are done. A seat on a person's
* own Linux account runs its own plugins and emits no hold token. Admin lane only: the door, or
* the Windows box host, holds the token.
*/
readonly "releaseGameHold": {
    <Config extends OperationConfig | undefined = undefined>(token: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReleaseGameHold401", typeof ReleaseGameHold401.Type> | PunktfunkError<"ReleaseGameHold404", typeof ReleaseGameHold404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(token: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReleaseGameHold401", typeof ReleaseGameHold401.Type> | PunktfunkError<"ReleaseGameHold404", typeof ReleaseGameHold404.Type>>;
  }
  /**
* For a client on this same device: the host starts the title on its own screen, with no
* stream, and holds it until it is gone. What happens next rides `GET /status` as a `local`
* row. The operator always may; a paired device may when it holds the launch grant and calls
* from this device. The title is the owner profile's, whichever device asked.
*/
readonly "launchGame": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof LaunchGameRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof LaunchGame200.Type | typeof LaunchGame202.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"LaunchGame401", typeof LaunchGame401.Type> | PunktfunkError<"LaunchGame403", typeof LaunchGame403.Type> | PunktfunkError<"LaunchGame404", typeof LaunchGame404.Type> | PunktfunkError<"LaunchGame409", typeof LaunchGame409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof LaunchGameRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof LaunchGame200.Type | typeof LaunchGame202.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"LaunchGame401", typeof LaunchGame401.Type> | PunktfunkError<"LaunchGame403", typeof LaunchGame403.Type> | PunktfunkError<"LaunchGame404", typeof LaunchGame404.Type> | PunktfunkError<"LaunchGame409", typeof LaunchGame409.Type>>;
  }
  /**
* Preference changes apply to the next session; a running session keeps its GPU.
*/
readonly "listGpus": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListGpus200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListGpus401", typeof ListGpus401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListGpus200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListGpus401", typeof ListGpus401.Type>>;
  }
  /**
* `auto` = env pin else max VRAM on Windows, NVIDIA else the encode render node on Linux;
* `manual` pins capture+encode. Applies to the next session.
* An absent preferred GPU falls back to auto rather than failing the session. A seat's host
* follows the box's preference and refuses one of its own.
*/
readonly "setGpuPreference": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetGpuPreferenceRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetGpuPreference200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetGpuPreference400", typeof SetGpuPreference400.Type> | PunktfunkError<"SetGpuPreference401", typeof SetGpuPreference401.Type> | PunktfunkError<"SetGpuPreference409", typeof SetGpuPreference409.Type> | PunktfunkError<"SetGpuPreference500", typeof SetGpuPreference500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetGpuPreferenceRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetGpuPreference200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetGpuPreference400", typeof SetGpuPreference400.Type> | PunktfunkError<"SetGpuPreference401", typeof SetGpuPreference401.Type> | PunktfunkError<"SetGpuPreference409", typeof SetGpuPreference409.Type> | PunktfunkError<"SetGpuPreference500", typeof SetGpuPreference500.Type>>;
  }
  /**
* Unauthenticated: `require_auth` exempts it.
*/
readonly "getHealth": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetHealth200.Type, Config>, HttpClientError.HttpClientError | SchemaError>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetHealth200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError>;
  }
  /**
* Empty document when none is stored. On a seat host on a person's own account, empty on
* every lane but that person's own: their hooks may carry their webhooks' secrets.
*/
readonly "getHooks": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetHooks200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHooks401", typeof GetHooks401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetHooks200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHooks401", typeof GetHooks401.Type>>;
  }
  /**
* Whole-document PUT, not a patch. Applies from the next event. Commands run as the host
* user (the interactive session on Windows). An `elevated` hook is refused until an
* administrator turns elevated commands on at the host (`HostInfo.elevated_commands`). A
* seat host on a person's own account takes hooks from that person's own session alone, and
* runs only those. On a Windows seat that session names no `hmac_secret_file`.
*/
readonly "setHooks": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetHooksRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetHooks200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetHooks400", typeof SetHooks400.Type> | PunktfunkError<"SetHooks401", typeof SetHooks401.Type> | PunktfunkError<"SetHooks403", typeof SetHooks403.Type> | PunktfunkError<"SetHooks500", typeof SetHooks500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetHooksRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetHooks200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetHooks400", typeof SetHooks400.Type> | PunktfunkError<"SetHooks401", typeof SetHooks401.Type> | PunktfunkError<"SetHooks403", typeof SetHooks403.Type> | PunktfunkError<"SetHooks500", typeof SetHooks500.Type>>;
  }
  /**
* Host identity and capabilities
*/
readonly "getHostInfo": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetHostInfo200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHostInfo401", typeof GetHostInfo401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetHostInfo200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHostInfo401", typeof GetHostInfo401.Type>>;
  }
  /**
* Audio output streams on the host right now, by app. Empty on a host that cannot list them.
*/
readonly "getPlayingApps": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPlayingApps200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPlayingApps401", typeof GetPlayingApps401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPlayingApps200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPlayingApps401", typeof GetPlayingApps401.Type>>;
  }
  /**
* Every setting this host acts on, with the value in force and what set it.
*/
readonly "getHostSettings": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetHostSettings200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHostSettings401", typeof GetHostSettings401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetHostSettings200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHostSettings401", typeof GetHostSettings401.Type>>;
  }
  /**
* Partial: only the named settings change, and `null` resets one. Every value is checked
* before anything is written. Applies per setting's `apply`: at once, the next session, or a
* restart. `tray_autostart` rewrites the tray's autostart entry here.
*/
readonly "patchHostSettings": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof PatchHostSettingsRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof PatchHostSettings200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PatchHostSettings400", typeof PatchHostSettings400.Type> | PunktfunkError<"PatchHostSettings401", typeof PatchHostSettings401.Type> | PunktfunkError<"PatchHostSettings500", typeof PatchHostSettings500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof PatchHostSettingsRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof PatchHostSettings200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PatchHostSettings400", typeof PatchHostSettings400.Type> | PunktfunkError<"PatchHostSettings401", typeof PatchHostSettings401.Type> | PunktfunkError<"PatchHostSettings500", typeof PatchHostSettings500.Type>>;
  }
  /**
* The mode and accent colour of the desktop this host runs on, for a console that follows it.
* Every field is nullable: "no answer" is a real state, and the console renders it as
* "none detected" rather than guessing.
*/
readonly "getHostTheme": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetHostTheme200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHostTheme401", typeof GetHostTheme401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetHostTheme200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetHostTheme401", typeof GetHostTheme401.Type>>;
  }
  /**
* The chosen invite server, whether this host makes invites, and every open one with its links.
*/
readonly "listInvites": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListInvites200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListInvites401", typeof ListInvites401.Type> | PunktfunkError<"ListInvites503", typeof ListInvites503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListInvites200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListInvites401", typeof ListInvites401.Type> | PunktfunkError<"ListInvites503", typeof ListInvites503.Type>>;
  }
  /**
* The host registers it at the invite server at once. Refused while no server is chosen, while
* the host lets devices in without pairing, and on a seat's host.
*/
readonly "createInvite": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateInviteRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof CreateInvite201.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateInvite400", typeof CreateInvite400.Type> | PunktfunkError<"CreateInvite401", typeof CreateInvite401.Type> | PunktfunkError<"CreateInvite409", typeof CreateInvite409.Type> | PunktfunkError<"CreateInvite500", typeof CreateInvite500.Type> | PunktfunkError<"CreateInvite503", typeof CreateInvite503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateInviteRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof CreateInvite201.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateInvite400", typeof CreateInvite400.Type> | PunktfunkError<"CreateInvite401", typeof CreateInvite401.Type> | PunktfunkError<"CreateInvite409", typeof CreateInvite409.Type> | PunktfunkError<"CreateInvite500", typeof CreateInvite500.Type> | PunktfunkError<"CreateInvite503", typeof CreateInvite503.Type>>;
  }
  /**
* The box's host asks it of a seat's host before it sends the device there. The seat's host
* punches to the device for five seconds and answers with its own public address.
*/
readonly "openInvitePath": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof OpenInvitePathRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof OpenInvitePath200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"OpenInvitePath400", typeof OpenInvitePath400.Type> | PunktfunkError<"OpenInvitePath401", typeof OpenInvitePath401.Type> | PunktfunkError<"OpenInvitePath409", typeof OpenInvitePath409.Type> | PunktfunkError<"OpenInvitePath503", typeof OpenInvitePath503.Type> | PunktfunkError<"OpenInvitePath504", typeof OpenInvitePath504.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof OpenInvitePathRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof OpenInvitePath200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"OpenInvitePath400", typeof OpenInvitePath400.Type> | PunktfunkError<"OpenInvitePath401", typeof OpenInvitePath401.Type> | PunktfunkError<"OpenInvitePath409", typeof OpenInvitePath409.Type> | PunktfunkError<"OpenInvitePath503", typeof OpenInvitePath503.Type> | PunktfunkError<"OpenInvitePath504", typeof OpenInvitePath504.Type>>;
  }
  /**
* Its link stops working at once, the invite server forgets it, and no device comes back through
* it. A session goes on. Access that lasts as long as the invite ends with that session.
*/
readonly "closeInvite": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CloseInvite401", typeof CloseInvite401.Type> | PunktfunkError<"CloseInvite404", typeof CloseInvite404.Type> | PunktfunkError<"CloseInvite500", typeof CloseInvite500.Type> | PunktfunkError<"CloseInvite503", typeof CloseInvite503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CloseInvite401", typeof CloseInvite401.Type> | PunktfunkError<"CloseInvite404", typeof CloseInvite404.Type> | PunktfunkError<"CloseInvite500", typeof CloseInvite500.Type> | PunktfunkError<"CloseInvite503", typeof CloseInvite503.Type>>;
  }
  /**
* The device gets the access the invite gives, once it proves the certificate its code names.
* It has ten minutes to connect.
*/
readonly "approveInviteKnock": {
    <Config extends OperationConfig | undefined = undefined>(id: string, knock: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ApproveInviteKnock401", typeof ApproveInviteKnock401.Type> | PunktfunkError<"ApproveInviteKnock404", typeof ApproveInviteKnock404.Type> | PunktfunkError<"ApproveInviteKnock409", typeof ApproveInviteKnock409.Type> | PunktfunkError<"ApproveInviteKnock503", typeof ApproveInviteKnock503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, knock: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ApproveInviteKnock401", typeof ApproveInviteKnock401.Type> | PunktfunkError<"ApproveInviteKnock404", typeof ApproveInviteKnock404.Type> | PunktfunkError<"ApproveInviteKnock409", typeof ApproveInviteKnock409.Type> | PunktfunkError<"ApproveInviteKnock503", typeof ApproveInviteKnock503.Type>>;
  }
  /**
* It can't ask again through this invite.
*/
readonly "denyInviteKnock": {
    <Config extends OperationConfig | undefined = undefined>(id: string, knock: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DenyInviteKnock401", typeof DenyInviteKnock401.Type> | PunktfunkError<"DenyInviteKnock404", typeof DenyInviteKnock404.Type> | PunktfunkError<"DenyInviteKnock500", typeof DenyInviteKnock500.Type> | PunktfunkError<"DenyInviteKnock503", typeof DenyInviteKnock503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, knock: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DenyInviteKnock401", typeof DenyInviteKnock401.Type> | PunktfunkError<"DenyInviteKnock404", typeof DenyInviteKnock404.Type> | PunktfunkError<"DenyInviteKnock500", typeof DenyInviteKnock500.Type> | PunktfunkError<"DenyInviteKnock503", typeof DenyInviteKnock503.Type>>;
  }
  /**
* Plugin-synced entries plus custom ones. Art the host can serve is rewritten to this API's
* art proxy, local paths and remote URLs alike; a URL the proxy already refused passes
* through. `?provider=` / `?platform=` (case-insensitive) narrow. `?as=` names a profile: the
* library as it plays it, the box's with the profile's own layer on top, and each title it has
* launched carries its own numbers in `stats.mine`.
* 
* The operator lane sees hidden titles (`hidden: true`) so the console can un-hide them; with
* `as`, those the profile hides, and none the box hides. Every other lane is filtered upstream
* and cannot tell they exist.
*/
readonly "getLibrary": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetLibrary200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibrary401", typeof GetLibrary401.Type> | PunktfunkError<"GetLibrary404", typeof GetLibrary404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetLibrary200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibrary401", typeof GetLibrary401.Type> | PunktfunkError<"GetLibrary404", typeof GetLibrary404.Type>>;
  }
  /**
* Each source whose plugin reported accounts, with the ones `as` chose; no `as` is the owner's.
* Empty for a profile with a desktop of its own, whose own sign-in is its account. The
* operator's alone.
*/
readonly "getLibraryAccounts": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryAccountsParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetLibraryAccounts200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryAccounts401", typeof GetLibraryAccounts401.Type> | PunktfunkError<"GetLibraryAccounts404", typeof GetLibraryAccounts404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryAccountsParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetLibraryAccounts200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryAccounts401", typeof GetLibraryAccounts401.Type> | PunktfunkError<"GetLibraryAccounts404", typeof GetLibraryAccounts404.Type>>;
  }
  /**
* The profile's library then lists and starts the titles of `chosen`, and those every account
* has. The owner's choice also says which non-Steam games a seat gets. It never narrows another
* profile's library. The operator's alone. Emits `library.changed` on a real change.
*/
readonly "chooseLibraryAccounts": {
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly params?: typeof ChooseLibraryAccountsParams.Encoded | undefined; readonly payload: typeof ChooseLibraryAccountsRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ChooseLibraryAccounts200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ChooseLibraryAccounts401", typeof ChooseLibraryAccounts401.Type> | PunktfunkError<"ChooseLibraryAccounts404", typeof ChooseLibraryAccounts404.Type> | PunktfunkError<"ChooseLibraryAccounts409", typeof ChooseLibraryAccounts409.Type> | PunktfunkError<"ChooseLibraryAccounts500", typeof ChooseLibraryAccounts500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly params?: typeof ChooseLibraryAccountsParams.Encoded | undefined; readonly payload: typeof ChooseLibraryAccountsRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ChooseLibraryAccounts200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ChooseLibraryAccounts401", typeof ChooseLibraryAccounts401.Type> | PunktfunkError<"ChooseLibraryAccounts404", typeof ChooseLibraryAccounts404.Type> | PunktfunkError<"ChooseLibraryAccounts409", typeof ChooseLibraryAccounts409.Type> | PunktfunkError<"ChooseLibraryAccounts500", typeof ChooseLibraryAccounts500.Type>>;
  }
  /**
* The strictest rating the profile's library shows, and the titles the operator allows past it.
* The operator's alone.
*/
readonly "getAgeLimit": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof GetAgeLimitParams.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetAgeLimit200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetAgeLimit401", typeof GetAgeLimit401.Type> | PunktfunkError<"GetAgeLimit404", typeof GetAgeLimit404.Type> | PunktfunkError<"GetAgeLimit409", typeof GetAgeLimit409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof GetAgeLimitParams.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof GetAgeLimit200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetAgeLimit401", typeof GetAgeLimit401.Type> | PunktfunkError<"GetAgeLimit404", typeof GetAgeLimit404.Type> | PunktfunkError<"GetAgeLimit409", typeof GetAgeLimit409.Type>>;
  }
  /**
* The profile's library then lists and starts only titles rated up to `limit`. The limit's own
* board decides where it rated a title, else the strictest age another board gave. A title with
* no known rating, a launcher and a title added by hand on the profile's desktop are held back
* until allowed (`PUT /library/allowed/{id}`). It limits the library, not what the profile's
* desktop reaches. The operator's alone. Emits `library.changed` on a real change.
*/
readonly "setAgeLimit": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof SetAgeLimitParams.Encoded; readonly payload: typeof SetAgeLimitRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetAgeLimit200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetAgeLimit400", typeof SetAgeLimit400.Type> | PunktfunkError<"SetAgeLimit401", typeof SetAgeLimit401.Type> | PunktfunkError<"SetAgeLimit404", typeof SetAgeLimit404.Type> | PunktfunkError<"SetAgeLimit409", typeof SetAgeLimit409.Type> | PunktfunkError<"SetAgeLimit500", typeof SetAgeLimit500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof SetAgeLimitParams.Encoded; readonly payload: typeof SetAgeLimitRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetAgeLimit200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetAgeLimit400", typeof SetAgeLimit400.Type> | PunktfunkError<"SetAgeLimit401", typeof SetAgeLimit401.Type> | PunktfunkError<"SetAgeLimit404", typeof SetAgeLimit404.Type> | PunktfunkError<"SetAgeLimit409", typeof SetAgeLimit409.Type> | PunktfunkError<"SetAgeLimit500", typeof SetAgeLimit500.Type>>;
  }
  /**
* The profile's library shows and starts it whatever its rating. Kept while the profile has no
* limit. The id is not required to exist now. The operator's alone. Emits `library.changed` on a
* real change.
*/
readonly "setAgeAllowed": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params: typeof SetAgeAllowedParams.Encoded; readonly payload: typeof SetAgeAllowedRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetAgeAllowed200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetAgeAllowed400", typeof SetAgeAllowed400.Type> | PunktfunkError<"SetAgeAllowed401", typeof SetAgeAllowed401.Type> | PunktfunkError<"SetAgeAllowed404", typeof SetAgeAllowed404.Type> | PunktfunkError<"SetAgeAllowed409", typeof SetAgeAllowed409.Type> | PunktfunkError<"SetAgeAllowed500", typeof SetAgeAllowed500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params: typeof SetAgeAllowedParams.Encoded; readonly payload: typeof SetAgeAllowedRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetAgeAllowed200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetAgeAllowed400", typeof SetAgeAllowed400.Type> | PunktfunkError<"SetAgeAllowed401", typeof SetAgeAllowed401.Type> | PunktfunkError<"SetAgeAllowed404", typeof SetAgeAllowed404.Type> | PunktfunkError<"SetAgeAllowed409", typeof SetAgeAllowed409.Type> | PunktfunkError<"SetAgeAllowed500", typeof SetAgeAllowed500.Type>>;
  }
  /**
* Resolves `kind` (`portrait` | `hero` | `logo` | `header`) for a catalog id and returns the
* bytes: a launcher's cover cache on the host disk, or a remote URL the host fetches once on
* the first miss and then serves from its own store. Unknown id or kind is 404 so the client
* can try the next candidate, and so is a URL the fetch refused — `GET /library` advertises
* that one verbatim again. The response carries `Cache-Control` and an `ETag` of the bytes; a
* request whose `If-None-Match` names that tag gets 304 with no body. On a Linux door the
* covers are in the owner's home, and the owner's host serves them while it runs. A cover of a
* profile's own title on its seat's disk comes from that seat's host while it runs. With `as`,
* the art as that profile sees it: its own picks first.
* 
* `v` is the version `GET /library` listed the cover under. A host that lists another for the
* slot answers `Cache-Control: no-store`: the door's library copy trails the owner's, and its
* cover kept under the owner's newer URL would show for a day.
*/
readonly "getLibraryArt": {
    <Config extends OperationConfig | undefined = undefined>(id: string, kind: string, options: { readonly params?: typeof GetLibraryArtParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<Uint8Array | void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryArt401", typeof GetLibraryArt401.Type> | PunktfunkError<"GetLibraryArt404", typeof GetLibraryArt404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, kind: string, options: { readonly params?: typeof GetLibraryArtParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<Uint8Array | void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryArt401", typeof GetLibraryArt401.Type> | PunktfunkError<"GetLibraryArt404", typeof GetLibraryArt404.Type>>;
  }
  /**
* Resolves `kind` (`portrait` | `hero` | `logo` | `header`) for a catalog id and returns the
* bytes: a launcher's cover cache on the host disk, or a remote URL the host fetches once on
* the first miss and then serves from its own store. Unknown id or kind is 404 so the client
* can try the next candidate, and so is a URL the fetch refused — `GET /library` advertises
* that one verbatim again. The response carries `Cache-Control` and an `ETag` of the bytes; a
* request whose `If-None-Match` names that tag gets 304 with no body. On a Linux door the
* covers are in the owner's home, and the owner's host serves them while it runs. A cover of a
* profile's own title on its seat's disk comes from that seat's host while it runs. With `as`,
* the art as that profile sees it: its own picks first.
* 
* `v` is the version `GET /library` listed the cover under. A host that lists another for the
* slot answers `Cache-Control: no-store`: the door's library copy trails the owner's, and its
* cover kept under the owner's newer URL would show for a day.
*/
readonly "getLibraryArtStream": (id: string, kind: string, options: { readonly params?: typeof GetLibraryArtParams.Encoded | undefined } | undefined) => Stream.Stream<Uint8Array, HttpClientError.HttpClientError>
  /**
* One `library.changed` frame per change to the library this host serves, each with its seq as
* `id:`. `event: live` follows the catch-up; `event: dropped` means the cursor is no longer
* usable and the library must be fetched again. Pass the first library page's `event_seq` as
* `since`. A paired device's stream ends when the device is unpaired or its access lapses.
*/
readonly "streamLibraryChanges": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StreamLibraryChangesParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StreamLibraryChanges401", typeof StreamLibraryChanges401.Type> | PunktfunkError<"StreamLibraryChanges403", typeof StreamLibraryChanges403.Type> | PunktfunkError<"StreamLibraryChanges503", typeof StreamLibraryChanges503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StreamLibraryChangesParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StreamLibraryChanges401", typeof StreamLibraryChanges401.Type> | PunktfunkError<"StreamLibraryChanges403", typeof StreamLibraryChanges403.Type> | PunktfunkError<"StreamLibraryChanges503", typeof StreamLibraryChanges503.Type>>;
  }
  /**
* One `library.changed` frame per change to the library this host serves, each with its seq as
* `id:`. `event: live` follows the catch-up; `event: dropped` means the cursor is no longer
* usable and the library must be fetched again. Pass the first library page's `event_seq` as
* `since`. A paired device's stream ends when the device is unpaired or its access lapses.
*/
readonly "streamLibraryChangesSse": (options: { readonly params?: typeof StreamLibraryChangesParams.Encoded | undefined } | undefined) => Stream.Stream<{ readonly event: string; readonly id: string | undefined; readonly data: typeof StreamLibraryChanges200Sse.Type }, HttpClientError.HttpClientError | SchemaError | Sse.Retry | Sse.SseError, typeof StreamLibraryChanges200Sse.DecodingServices>
  /**
* A user-curated entry. The host assigns a stable id, returned in the body. On a seat host it is
* that host's own title, under an `own:` id, kept in its own config folder and run as its
* account; the box lists its name, details and picture for the seat's profile. On a profile that
* uses an existing account only that person adds one, from their own session.
*/
readonly "createCustomGame": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateCustomGameRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof CreateCustomGame201.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateCustomGame400", typeof CreateCustomGame400.Type> | PunktfunkError<"CreateCustomGame401", typeof CreateCustomGame401.Type> | PunktfunkError<"CreateCustomGame403", typeof CreateCustomGame403.Type> | PunktfunkError<"CreateCustomGame500", typeof CreateCustomGame500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateCustomGameRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof CreateCustomGame201.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateCustomGame400", typeof CreateCustomGame400.Type> | PunktfunkError<"CreateCustomGame401", typeof CreateCustomGame401.Type> | PunktfunkError<"CreateCustomGame403", typeof CreateCustomGame403.Type> | PunktfunkError<"CreateCustomGame500", typeof CreateCustomGame500.Type>>;
  }
  /**
* Operator lane only: the hint names host paths, which is why the catalog read
* model leaves it out. The paired-cert allowlist names `GET /library` exactly. On a person's
* own account a title of its own is that person's alone to read: any other lane gets the 404.
*/
readonly "getCustomGame": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetCustomGame200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetCustomGame401", typeof GetCustomGame401.Type> | PunktfunkError<"GetCustomGame404", typeof GetCustomGame404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetCustomGame200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetCustomGame401", typeof GetCustomGame401.Type> | PunktfunkError<"GetCustomGame404", typeof GetCustomGame404.Type>>;
  }
  readonly "updateCustomGame": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof UpdateCustomGameRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UpdateCustomGame200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateCustomGame400", typeof UpdateCustomGame400.Type> | PunktfunkError<"UpdateCustomGame401", typeof UpdateCustomGame401.Type> | PunktfunkError<"UpdateCustomGame403", typeof UpdateCustomGame403.Type> | PunktfunkError<"UpdateCustomGame404", typeof UpdateCustomGame404.Type> | PunktfunkError<"UpdateCustomGame409", typeof UpdateCustomGame409.Type> | PunktfunkError<"UpdateCustomGame500", typeof UpdateCustomGame500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof UpdateCustomGameRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof UpdateCustomGame200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateCustomGame400", typeof UpdateCustomGame400.Type> | PunktfunkError<"UpdateCustomGame401", typeof UpdateCustomGame401.Type> | PunktfunkError<"UpdateCustomGame403", typeof UpdateCustomGame403.Type> | PunktfunkError<"UpdateCustomGame404", typeof UpdateCustomGame404.Type> | PunktfunkError<"UpdateCustomGame409", typeof UpdateCustomGame409.Type> | PunktfunkError<"UpdateCustomGame500", typeof UpdateCustomGame500.Type>>;
  }
  readonly "deleteCustomGame": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteCustomGame401", typeof DeleteCustomGame401.Type> | PunktfunkError<"DeleteCustomGame403", typeof DeleteCustomGame403.Type> | PunktfunkError<"DeleteCustomGame404", typeof DeleteCustomGame404.Type> | PunktfunkError<"DeleteCustomGame409", typeof DeleteCustomGame409.Type> | PunktfunkError<"DeleteCustomGame500", typeof DeleteCustomGame500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteCustomGame401", typeof DeleteCustomGame401.Type> | PunktfunkError<"DeleteCustomGame403", typeof DeleteCustomGame403.Type> | PunktfunkError<"DeleteCustomGame404", typeof DeleteCustomGame404.Type> | PunktfunkError<"DeleteCustomGame409", typeof DeleteCustomGame409.Type> | PunktfunkError<"DeleteCustomGame500", typeof DeleteCustomGame500.Type>>;
  }
  /**
* Curation, not access control: the title leaves every play surface and launch resolution
* but is not deleted. The operator console still lists it (`hidden: true`) so it can return.
* The id is not required to exist now — a plugin mid-sync or an unmounted drive would
* otherwise refuse a choice that should stick. With `as`, the hide is that profile's own; it
* cannot bring back a title the box hides. A paired device that is that locked profile's person
* may set it too, hiding only a title the profile's library lists. Emits `library.changed` only
* on a real change.
*/
readonly "setLibraryEntryHidden": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetLibraryEntryHiddenParams.Encoded | undefined; readonly payload: typeof SetLibraryEntryHiddenRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetLibraryEntryHidden200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryEntryHidden400", typeof SetLibraryEntryHidden400.Type> | PunktfunkError<"SetLibraryEntryHidden401", typeof SetLibraryEntryHidden401.Type> | PunktfunkError<"SetLibraryEntryHidden403", typeof SetLibraryEntryHidden403.Type> | PunktfunkError<"SetLibraryEntryHidden404", typeof SetLibraryEntryHidden404.Type> | PunktfunkError<"SetLibraryEntryHidden500", typeof SetLibraryEntryHidden500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetLibraryEntryHiddenParams.Encoded | undefined; readonly payload: typeof SetLibraryEntryHiddenRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetLibraryEntryHidden200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryEntryHidden400", typeof SetLibraryEntryHidden400.Type> | PunktfunkError<"SetLibraryEntryHidden401", typeof SetLibraryEntryHidden401.Type> | PunktfunkError<"SetLibraryEntryHidden403", typeof SetLibraryEntryHidden403.Type> | PunktfunkError<"SetLibraryEntryHidden404", typeof SetLibraryEntryHidden404.Type> | PunktfunkError<"SetLibraryEntryHidden500", typeof SetLibraryEntryHidden500.Type>>;
  }
  /**
* Asks the plugin that lists the title to download it, or to resume a paused download. The
* operator always may; a paired device may when it holds the launch grant. Answers the
* download's row.
*/
readonly "installLibraryEntry": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof InstallLibraryEntry202.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallLibraryEntry401", typeof InstallLibraryEntry401.Type> | PunktfunkError<"InstallLibraryEntry403", typeof InstallLibraryEntry403.Type> | PunktfunkError<"InstallLibraryEntry404", typeof InstallLibraryEntry404.Type> | PunktfunkError<"InstallLibraryEntry409", typeof InstallLibraryEntry409.Type> | PunktfunkError<"InstallLibraryEntry502", typeof InstallLibraryEntry502.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof InstallLibraryEntry202.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallLibraryEntry401", typeof InstallLibraryEntry401.Type> | PunktfunkError<"InstallLibraryEntry403", typeof InstallLibraryEntry403.Type> | PunktfunkError<"InstallLibraryEntry404", typeof InstallLibraryEntry404.Type> | PunktfunkError<"InstallLibraryEntry409", typeof InstallLibraryEntry409.Type> | PunktfunkError<"InstallLibraryEntry502", typeof InstallLibraryEntry502.Type>>;
  }
  /**
* The plugin deletes what it downloaded for the title; saves stay. Refused while the title
* runs or a launch waits for it. A paired device needs the manage-games grant.
*/
readonly "uninstallLibraryEntry": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UninstallLibraryEntry401", typeof UninstallLibraryEntry401.Type> | PunktfunkError<"UninstallLibraryEntry403", typeof UninstallLibraryEntry403.Type> | PunktfunkError<"UninstallLibraryEntry404", typeof UninstallLibraryEntry404.Type> | PunktfunkError<"UninstallLibraryEntry409", typeof UninstallLibraryEntry409.Type> | PunktfunkError<"UninstallLibraryEntry502", typeof UninstallLibraryEntry502.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UninstallLibraryEntry401", typeof UninstallLibraryEntry401.Type> | PunktfunkError<"UninstallLibraryEntry403", typeof UninstallLibraryEntry403.Type> | PunktfunkError<"UninstallLibraryEntry404", typeof UninstallLibraryEntry404.Type> | PunktfunkError<"UninstallLibraryEntry409", typeof UninstallLibraryEntry409.Type> | PunktfunkError<"UninstallLibraryEntry502", typeof UninstallLibraryEntry502.Type>>;
  }
  /**
* The plugin stops and discards what it downloaded.
*/
readonly "cancelLibraryInstall": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CancelLibraryInstall401", typeof CancelLibraryInstall401.Type> | PunktfunkError<"CancelLibraryInstall404", typeof CancelLibraryInstall404.Type> | PunktfunkError<"CancelLibraryInstall409", typeof CancelLibraryInstall409.Type> | PunktfunkError<"CancelLibraryInstall502", typeof CancelLibraryInstall502.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CancelLibraryInstall401", typeof CancelLibraryInstall401.Type> | PunktfunkError<"CancelLibraryInstall404", typeof CancelLibraryInstall404.Type> | PunktfunkError<"CancelLibraryInstall409", typeof CancelLibraryInstall409.Type> | PunktfunkError<"CancelLibraryInstall502", typeof CancelLibraryInstall502.Type>>;
  }
  /**
* The plugin stops and keeps what it has; installing again resumes. The operator always may;
* a paired device may when it holds the manage-games grant.
*/
readonly "pauseLibraryInstall": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PauseLibraryInstall401", typeof PauseLibraryInstall401.Type> | PunktfunkError<"PauseLibraryInstall403", typeof PauseLibraryInstall403.Type> | PunktfunkError<"PauseLibraryInstall404", typeof PauseLibraryInstall404.Type> | PunktfunkError<"PauseLibraryInstall409", typeof PauseLibraryInstall409.Type> | PunktfunkError<"PauseLibraryInstall502", typeof PauseLibraryInstall502.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PauseLibraryInstall401", typeof PauseLibraryInstall401.Type> | PunktfunkError<"PauseLibraryInstall403", typeof PauseLibraryInstall403.Type> | PunktfunkError<"PauseLibraryInstall404", typeof PauseLibraryInstall404.Type> | PunktfunkError<"PauseLibraryInstall409", typeof PauseLibraryInstall409.Type> | PunktfunkError<"PauseLibraryInstall502", typeof PauseLibraryInstall502.Type>>;
  }
  /**
* Every source that has pushed a result, in the operator's order, with its switches and how
* many entries it has something for.
*/
readonly "listLibraryMetadata": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListLibraryMetadata200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListLibraryMetadata401", typeof ListLibraryMetadata401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListLibraryMetadata200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListLibraryMetadata401", typeof ListLibraryMetadata401.Type>>;
  }
  /**
* The array is the new order; each row sets `enabled` and `replace` ("Use for every game",
* art only). A source the array leaves out keeps its switches and goes after the named ones.
* Emits `library.changed`.
*/
readonly "setLibraryMetadata": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetLibraryMetadataRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetLibraryMetadata200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryMetadata401", typeof SetLibraryMetadata401.Type> | PunktfunkError<"SetLibraryMetadata500", typeof SetLibraryMetadata500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetLibraryMetadataRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetLibraryMetadata200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryMetadata401", typeof SetLibraryMetadata401.Type> | PunktfunkError<"SetLibraryMetadata500", typeof SetLibraryMetadata500.Type>>;
  }
  /**
* Everything the source has, keyed by library id: art for the four slots and `GameMeta`
* fields. The host merges it into `GET /library` at read time; a source fills only what the
* entry lacks unless the operator set it to replace art. A value the host does not store is
* dropped, not refused. A new source takes its place in the order by `matching`, exact first.
* Emits `library.changed` with the source as `source` when anything changed.
*/
readonly "putLibraryMetadata": {
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly payload: typeof PutLibraryMetadataRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof PutLibraryMetadata200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PutLibraryMetadata400", typeof PutLibraryMetadata400.Type> | PunktfunkError<"PutLibraryMetadata401", typeof PutLibraryMetadata401.Type> | PunktfunkError<"PutLibraryMetadata403", typeof PutLibraryMetadata403.Type> | PunktfunkError<"PutLibraryMetadata500", typeof PutLibraryMetadata500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly payload: typeof PutLibraryMetadataRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof PutLibraryMetadata200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PutLibraryMetadata400", typeof PutLibraryMetadata400.Type> | PunktfunkError<"PutLibraryMetadata401", typeof PutLibraryMetadata401.Type> | PunktfunkError<"PutLibraryMetadata403", typeof PutLibraryMetadata403.Type> | PunktfunkError<"PutLibraryMetadata500", typeof PutLibraryMetadata500.Type>>;
  }
  /**
* Its result and its place in the order, for plugin uninstall. Emits `library.changed`
* when there was anything to forget.
*/
readonly "deleteLibraryMetadata": {
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof DeleteLibraryMetadata200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteLibraryMetadata400", typeof DeleteLibraryMetadata400.Type> | PunktfunkError<"DeleteLibraryMetadata401", typeof DeleteLibraryMetadata401.Type> | PunktfunkError<"DeleteLibraryMetadata403", typeof DeleteLibraryMetadata403.Type> | PunktfunkError<"DeleteLibraryMetadata500", typeof DeleteLibraryMetadata500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof DeleteLibraryMetadata200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteLibraryMetadata400", typeof DeleteLibraryMetadata400.Type> | PunktfunkError<"DeleteLibraryMetadata401", typeof DeleteLibraryMetadata401.Type> | PunktfunkError<"DeleteLibraryMetadata403", typeof DeleteLibraryMetadata403.Type> | PunktfunkError<"DeleteLibraryMetadata500", typeof DeleteLibraryMetadata500.Type>>;
  }
  /**
* The shared overrides, each game's entry and each source's, as `library-overrides.json`
* holds them. `GET /library` carries what each title resolves to. With `as`, the profile's own
* file: where it has an entry for a game or its source, that entry wins over the box's. Beside
* it, `box_sets`: the box's shared overrides it may point at, which only the console changes,
* and `box_games` and `box_sources`: the box's entries for what that profile's library lists.
*/
readonly "getLibraryOverrides": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryOverridesParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetLibraryOverrides200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryOverrides401", typeof GetLibraryOverrides401.Type> | PunktfunkError<"GetLibraryOverrides404", typeof GetLibraryOverrides404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryOverridesParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetLibraryOverrides200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryOverrides401", typeof GetLibraryOverrides401.Type> | PunktfunkError<"GetLibraryOverrides404", typeof GetLibraryOverrides404.Type>>;
  }
  /**
* `{ "set": id }` points the game at a shared override; fields alone are its own values;
* `{ "none": true }` leaves it to the device, whatever the source sets; `{}` clears its entry,
* and the game takes its source's. The id is not required to exist now, as with hiding.
* With `as`, the entry is that profile's own and `set` may name the box's shared override or
* the profile's; `{}` hands the game back to the box's entry. A paired device that is that
* locked profile's person may set it too, for a title the profile's library lists. Emits
* `library.changed`.
*/
readonly "setGameOverrides": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetGameOverridesParams.Encoded | undefined; readonly payload: typeof SetGameOverridesRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetGameOverrides200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetGameOverrides400", typeof SetGameOverrides400.Type> | PunktfunkError<"SetGameOverrides401", typeof SetGameOverrides401.Type> | PunktfunkError<"SetGameOverrides403", typeof SetGameOverrides403.Type> | PunktfunkError<"SetGameOverrides404", typeof SetGameOverrides404.Type> | PunktfunkError<"SetGameOverrides500", typeof SetGameOverrides500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetGameOverridesParams.Encoded | undefined; readonly payload: typeof SetGameOverridesRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetGameOverrides200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetGameOverrides400", typeof SetGameOverrides400.Type> | PunktfunkError<"SetGameOverrides401", typeof SetGameOverrides401.Type> | PunktfunkError<"SetGameOverrides403", typeof SetGameOverrides403.Type> | PunktfunkError<"SetGameOverrides404", typeof SetGameOverrides404.Type> | PunktfunkError<"SetGameOverrides500", typeof SetGameOverrides500.Type>>;
  }
  /**
* A named set of stream settings that games and sources point at. The host assigns its id.
* With `as`, it is that profile's own.
*/
readonly "createOverrideSet": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof CreateOverrideSetParams.Encoded | undefined; readonly payload: typeof CreateOverrideSetRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof CreateOverrideSet201.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateOverrideSet400", typeof CreateOverrideSet400.Type> | PunktfunkError<"CreateOverrideSet401", typeof CreateOverrideSet401.Type> | PunktfunkError<"CreateOverrideSet404", typeof CreateOverrideSet404.Type> | PunktfunkError<"CreateOverrideSet409", typeof CreateOverrideSet409.Type> | PunktfunkError<"CreateOverrideSet500", typeof CreateOverrideSet500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof CreateOverrideSetParams.Encoded | undefined; readonly payload: typeof CreateOverrideSetRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof CreateOverrideSet201.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateOverrideSet400", typeof CreateOverrideSet400.Type> | PunktfunkError<"CreateOverrideSet401", typeof CreateOverrideSet401.Type> | PunktfunkError<"CreateOverrideSet404", typeof CreateOverrideSet404.Type> | PunktfunkError<"CreateOverrideSet409", typeof CreateOverrideSet409.Type> | PunktfunkError<"CreateOverrideSet500", typeof CreateOverrideSet500.Type>>;
  }
  /**
* A field left out keeps its value; `null` clears it. Every game and source that uses it
* follows. With `as`, one of that profile's own. Emits `library.changed` for each source they
* belong to.
*/
readonly "updateOverrideSet": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof UpdateOverrideSetParams.Encoded | undefined; readonly payload: typeof UpdateOverrideSetRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UpdateOverrideSet200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateOverrideSet400", typeof UpdateOverrideSet400.Type> | PunktfunkError<"UpdateOverrideSet401", typeof UpdateOverrideSet401.Type> | PunktfunkError<"UpdateOverrideSet404", typeof UpdateOverrideSet404.Type> | PunktfunkError<"UpdateOverrideSet409", typeof UpdateOverrideSet409.Type> | PunktfunkError<"UpdateOverrideSet500", typeof UpdateOverrideSet500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof UpdateOverrideSetParams.Encoded | undefined; readonly payload: typeof UpdateOverrideSetRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof UpdateOverrideSet200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateOverrideSet400", typeof UpdateOverrideSet400.Type> | PunktfunkError<"UpdateOverrideSet401", typeof UpdateOverrideSet401.Type> | PunktfunkError<"UpdateOverrideSet404", typeof UpdateOverrideSet404.Type> | PunktfunkError<"UpdateOverrideSet409", typeof UpdateOverrideSet409.Type> | PunktfunkError<"UpdateOverrideSet500", typeof UpdateOverrideSet500.Type>>;
  }
  /**
* The games and sources that used it lose their entry and go back to what the device
* decides. The answer counts them. With `as`, one of that profile's own, and only its entries
* lose theirs. Emits `library.changed` for each source they belong to.
*/
readonly "deleteOverrideSet": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof DeleteOverrideSetParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof DeleteOverrideSet200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteOverrideSet401", typeof DeleteOverrideSet401.Type> | PunktfunkError<"DeleteOverrideSet404", typeof DeleteOverrideSet404.Type> | PunktfunkError<"DeleteOverrideSet500", typeof DeleteOverrideSet500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof DeleteOverrideSetParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof DeleteOverrideSet200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteOverrideSet401", typeof DeleteOverrideSet401.Type> | PunktfunkError<"DeleteOverrideSet404", typeof DeleteOverrideSet404.Type> | PunktfunkError<"DeleteOverrideSet500", typeof DeleteOverrideSet500.Type>>;
  }
  /**
* The same body as a game's, without `none`: `{}` clears the source's entry. Each title of
* the source without an entry of its own takes it. With `as`, the entry is that profile's own
* and `set` may name the box's shared override or the profile's. A paired device that is that
* locked profile's person, and that profile's person session, may set it too, for a source
* with a title the profile's library lists. Emits `library.changed`.
*/
readonly "setSourceOverrides": {
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly params?: typeof SetSourceOverridesParams.Encoded | undefined; readonly payload: typeof SetSourceOverridesRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetSourceOverrides200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSourceOverrides400", typeof SetSourceOverrides400.Type> | PunktfunkError<"SetSourceOverrides401", typeof SetSourceOverrides401.Type> | PunktfunkError<"SetSourceOverrides403", typeof SetSourceOverrides403.Type> | PunktfunkError<"SetSourceOverrides404", typeof SetSourceOverrides404.Type> | PunktfunkError<"SetSourceOverrides500", typeof SetSourceOverrides500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(source: string, options: { readonly params?: typeof SetSourceOverridesParams.Encoded | undefined; readonly payload: typeof SetSourceOverridesRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetSourceOverrides200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSourceOverrides400", typeof SetSourceOverrides400.Type> | PunktfunkError<"SetSourceOverrides401", typeof SetSourceOverrides401.Type> | PunktfunkError<"SetSourceOverrides403", typeof SetSourceOverrides403.Type> | PunktfunkError<"SetSourceOverrides404", typeof SetSourceOverrides404.Type> | PunktfunkError<"SetSourceOverrides500", typeof SetSourceOverrides500.Type>>;
  }
  /**
* The custom entries this seat host keeps in its own config folder, each by its `own:` id,
* title, art and details such as its publisher and age ratings: never how it starts. A cover on
* its disk goes as this host's art path for it, never the file's. An answer over 2 MiB leaves the
* descriptions out. The box asks when the seat's library changes and when the seat comes
* up, and lists them for the seat's profile. A host that keeps none answers an empty list.
*/
readonly "listOwnTitles": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListOwnTitles200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListOwnTitles401", typeof ListOwnTitles401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListOwnTitles200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListOwnTitles401", typeof ListOwnTitles401.Type>>;
  }
  /**
* What a seat host's `GET /library/own` answered, for the profile `as` names, on the host that
* writes the library: the door hands it here, and a Windows box stores its seats' itself. Rows
* are checked as an Art & Metadata source's are: a row with a bad id or title, a cover that is
* neither `http(s)` nor the seat's art path for that slot, and a bad detail are dropped. An
* answer that isn't a list, lists more than 500 or names an id twice is refused, and the stored
* titles stay. Emits `library.changed` on a change.
*/
readonly "storeOwnTitles": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof StoreOwnTitlesParams.Encoded; readonly payload: typeof StoreOwnTitlesRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StoreOwnTitles400", typeof StoreOwnTitles400.Type> | PunktfunkError<"StoreOwnTitles401", typeof StoreOwnTitles401.Type> | PunktfunkError<"StoreOwnTitles403", typeof StoreOwnTitles403.Type> | PunktfunkError<"StoreOwnTitles404", typeof StoreOwnTitles404.Type> | PunktfunkError<"StoreOwnTitles409", typeof StoreOwnTitles409.Type> | PunktfunkError<"StoreOwnTitles500", typeof StoreOwnTitles500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof StoreOwnTitlesParams.Encoded; readonly payload: typeof StoreOwnTitlesRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StoreOwnTitles400", typeof StoreOwnTitles400.Type> | PunktfunkError<"StoreOwnTitles401", typeof StoreOwnTitles401.Type> | PunktfunkError<"StoreOwnTitles403", typeof StoreOwnTitles403.Type> | PunktfunkError<"StoreOwnTitles404", typeof StoreOwnTitles404.Type> | PunktfunkError<"StoreOwnTitles409", typeof StoreOwnTitles409.Type> | PunktfunkError<"StoreOwnTitles500", typeof StoreOwnTitles500.Type>>;
  }
  /**
* Title order, `limit` titles a page (60 when absent, 200 at most). `next_cursor` names the
* last title sent; pass it back as `cursor` for the next page. It is a place in the order, not
* an offset: a title added or removed between two pages neither repeats nor skips one.
* `q` matches inside the title, any case. `provider`, `platform`, `role` (`game`,
* `launcher`) and `install` (`installed`, `missing`) narrow, and `id` names one title, for a
* caller that needs only that entry. `age` names a rating (`PEGI 12`) and keeps the titles rated
* up to it, as that age limit would; `none` keeps the titles with no rating, and `held`, on the
* operator's lane, the ones the profile's age limit holds back. Lanes see what `GET /library` shows them, `as`
* included. `hidden=true` lists only hidden titles: every one on the operator's lane, and to
* a device that is the person of the profile `as` names, the titles that profile hides. Any
* other caller gets the page it would get without it. `event_seq` is where
* `GET /library/changes` picks up after this page.
*/
readonly "getLibraryPage": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryPageParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetLibraryPage200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryPage400", typeof GetLibraryPage400.Type> | PunktfunkError<"GetLibraryPage401", typeof GetLibraryPage401.Type> | PunktfunkError<"GetLibraryPage404", typeof GetLibraryPage404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetLibraryPageParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetLibraryPage200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLibraryPage400", typeof GetLibraryPage400.Type> | PunktfunkError<"GetLibraryPage401", typeof GetLibraryPage401.Type> | PunktfunkError<"GetLibraryPage404", typeof GetLibraryPage404.Type>>;
  }
  /**
* The operator's choice beats the entry's own art and every metadata source, and survives
* the provider's next reconcile. `url: null` clears the pick. The id is not required to
* exist now, as with hiding. With `as`, the pick is that profile's own and beats the box's for
* the same slot. Emits `library.changed`.
*/
readonly "setLibraryArtPick": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetLibraryArtPickParams.Encoded | undefined; readonly payload: typeof SetLibraryArtPickRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetLibraryArtPick200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryArtPick400", typeof SetLibraryArtPick400.Type> | PunktfunkError<"SetLibraryArtPick401", typeof SetLibraryArtPick401.Type> | PunktfunkError<"SetLibraryArtPick404", typeof SetLibraryArtPick404.Type> | PunktfunkError<"SetLibraryArtPick500", typeof SetLibraryArtPick500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetLibraryArtPickParams.Encoded | undefined; readonly payload: typeof SetLibraryArtPickRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetLibraryArtPick200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryArtPick400", typeof SetLibraryArtPick400.Type> | PunktfunkError<"SetLibraryArtPick401", typeof SetLibraryArtPick401.Type> | PunktfunkError<"SetLibraryArtPick404", typeof SetLibraryArtPick404.Type> | PunktfunkError<"SetLibraryArtPick500", typeof SetLibraryArtPick500.Type>>;
  }
  /**
* The payload is the desired set, keyed by `external_id`. The host diffs, keeps surviving
* host ids stable, and drops orphans. Empty array removes everything this provider owns.
* Emits `library.changed` with the provider as `source` when its rows or claim change.
* 
* `?store=` claims that store: entries surface as `<store>:<external_id>` with the store
* badge. One provider per store; a second claimant gets 409. Release the claim with
* `DELETE`, not an empty reconcile — a store can have zero installed titles.
*/
readonly "reconcileProviderEntries": {
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly params?: typeof ReconcileProviderEntriesParams.Encoded | undefined; readonly payload: typeof ReconcileProviderEntriesRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ReconcileProviderEntries200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReconcileProviderEntries400", typeof ReconcileProviderEntries400.Type> | PunktfunkError<"ReconcileProviderEntries401", typeof ReconcileProviderEntries401.Type> | PunktfunkError<"ReconcileProviderEntries409", typeof ReconcileProviderEntries409.Type> | PunktfunkError<"ReconcileProviderEntries500", typeof ReconcileProviderEntries500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly params?: typeof ReconcileProviderEntriesParams.Encoded | undefined; readonly payload: typeof ReconcileProviderEntriesRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ReconcileProviderEntries200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReconcileProviderEntries400", typeof ReconcileProviderEntries400.Type> | PunktfunkError<"ReconcileProviderEntries401", typeof ReconcileProviderEntries401.Type> | PunktfunkError<"ReconcileProviderEntries409", typeof ReconcileProviderEntries409.Type> | PunktfunkError<"ReconcileProviderEntries500", typeof ReconcileProviderEntries500.Type>>;
  }
  /**
* Everything owned by `{provider}`, for plugin uninstall. Emits `library.changed`
* when anything was removed.
*/
readonly "deleteProviderEntries": {
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof DeleteProviderEntries200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteProviderEntries400", typeof DeleteProviderEntries400.Type> | PunktfunkError<"DeleteProviderEntries401", typeof DeleteProviderEntries401.Type> | PunktfunkError<"DeleteProviderEntries500", typeof DeleteProviderEntries500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof DeleteProviderEntries200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteProviderEntries400", typeof DeleteProviderEntries400.Type> | PunktfunkError<"DeleteProviderEntries401", typeof DeleteProviderEntries401.Type> | PunktfunkError<"DeleteProviderEntries500", typeof DeleteProviderEntries500.Type>>;
  }
  /**
* The whole list, not a delta. The console offers them per profile, and an entry of `PUT
* /library/provider/{provider}` names the ones it belongs to in `accounts` and the ones that
* hide it in `hidden_by`. Send it before the entries. Emits `library.changed` on a change.
*/
readonly "reportProviderAccounts": {
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly payload: typeof ReportProviderAccountsRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportProviderAccounts400", typeof ReportProviderAccounts400.Type> | PunktfunkError<"ReportProviderAccounts401", typeof ReportProviderAccounts401.Type> | PunktfunkError<"ReportProviderAccounts403", typeof ReportProviderAccounts403.Type> | PunktfunkError<"ReportProviderAccounts500", typeof ReportProviderAccounts500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly payload: typeof ReportProviderAccountsRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportProviderAccounts400", typeof ReportProviderAccounts400.Type> | PunktfunkError<"ReportProviderAccounts401", typeof ReportProviderAccounts401.Type> | PunktfunkError<"ReportProviderAccounts403", typeof ReportProviderAccounts403.Type> | PunktfunkError<"ReportProviderAccounts500", typeof ReportProviderAccounts500.Type>>;
  }
  /**
* The body restates every title the plugin is downloading, has paused, or just finished,
* keyed by `external_id`. Send it on change at most once a second, and every 5 s while any
* row is `queued`, `downloading` or `installing`: a row not restated for 30 s counts as
* stalled, and a launch waiting on it gives up.
*/
readonly "reportProviderDownloads": {
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly payload: typeof ReportProviderDownloadsRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ReportProviderDownloads200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportProviderDownloads400", typeof ReportProviderDownloads400.Type> | PunktfunkError<"ReportProviderDownloads401", typeof ReportProviderDownloads401.Type> | PunktfunkError<"ReportProviderDownloads403", typeof ReportProviderDownloads403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly payload: typeof ReportProviderDownloadsRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ReportProviderDownloads200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportProviderDownloads400", typeof ReportProviderDownloads400.Type> | PunktfunkError<"ReportProviderDownloads401", typeof ReportProviderDownloads401.Type> | PunktfunkError<"ReportProviderDownloads403", typeof ReportProviderDownloads403.Type>>;
  }
  /**
* Live counterpart to reconcile `detect` hints: the body is the complete running set
* ([`crate::runstate`]). Missed events and plugin restarts self-correct on the next PUT.
* 
* Authoritative for [`crate::runstate::REPORT_TTL`] unless restated; a dead plugin then
* falls back to process scanning. Re-report on change and on a timer inside the window.
* Titles the provider does not currently publish count as `unknown`, not an error — a
* report may race its own reconcile.
*/
readonly "reportProviderRunning": {
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly payload: typeof ReportProviderRunningRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ReportProviderRunning200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportProviderRunning400", typeof ReportProviderRunning400.Type> | PunktfunkError<"ReportProviderRunning401", typeof ReportProviderRunning401.Type> | PunktfunkError<"ReportProviderRunning403", typeof ReportProviderRunning403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(provider: string, options: { readonly payload: typeof ReportProviderRunningRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ReportProviderRunning200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReportProviderRunning400", typeof ReportProviderRunning400.Type> | PunktfunkError<"ReportProviderRunning401", typeof ReportProviderRunning401.Type> | PunktfunkError<"ReportProviderRunning403", typeof ReportProviderRunning403.Type>>;
  }
  /**
* One row per installed library plugin, with its enable state. Sources default to
* enabled; disabling hides titles from the next read. The custom store is not a
* source and is always on. Every row is
* `origin: "plugin"`. With `as`, a source is off when the box or the profile turned it off, and
* `off_by` says which.
*/
readonly "listLibraryScanners": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof ListLibraryScannersParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListLibraryScanners200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListLibraryScanners401", typeof ListLibraryScanners401.Type> | PunktfunkError<"ListLibraryScanners404", typeof ListLibraryScanners404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof ListLibraryScannersParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListLibraryScanners200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListLibraryScanners401", typeof ListLibraryScanners401.Type> | PunktfunkError<"ListLibraryScanners404", typeof ListLibraryScanners404.Type>>;
  }
  /**
* Takes effect on the next library read. Disabling hides titles; the plugin may keep
* reconciling while off. Nothing is deleted. With `as`, the switch is that profile's own: it
* turns a source off for the profile, and cannot turn on one the box turned off. A paired device
* that is that locked profile's person may set it too. Emits `library.changed` when the state
* changes.
*/
readonly "setLibraryScanner": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetLibraryScannerParams.Encoded | undefined; readonly payload: typeof SetLibraryScannerRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetLibraryScanner200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryScanner401", typeof SetLibraryScanner401.Type> | PunktfunkError<"SetLibraryScanner403", typeof SetLibraryScanner403.Type> | PunktfunkError<"SetLibraryScanner404", typeof SetLibraryScanner404.Type> | PunktfunkError<"SetLibraryScanner500", typeof SetLibraryScanner500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof SetLibraryScannerParams.Encoded | undefined; readonly payload: typeof SetLibraryScannerRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetLibraryScanner200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetLibraryScanner401", typeof SetLibraryScanner401.Type> | PunktfunkError<"SetLibraryScanner403", typeof SetLibraryScanner403.Type> | PunktfunkError<"SetLibraryScanner404", typeof SetLibraryScanner404.Type> | PunktfunkError<"SetLibraryScanner500", typeof SetLibraryScanner500.Type>>;
  }
  /**
* Bearer: `<config>/tray-token`, which every local account but a seat's may read; loopback only.
*/
readonly "getLocalSummary": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetLocalSummary200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLocalSummary401", typeof GetLocalSummary401.Type> | PunktfunkError<"GetLocalSummary404", typeof GetLocalSummary404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetLocalSummary200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetLocalSummary401", typeof GetLocalSummary401.Type> | PunktfunkError<"GetLocalSummary404", typeof GetLocalSummary404.Type>>;
  }
  /**
* In-memory, DEBUG and above, independent of `RUST_LOG`. Poll with `after` = last
* `next`. `dropped: true` means the ring wrapped between polls and entries were
* evicted.
*/
readonly "logsGet": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof LogsGetParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof LogsGet200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"LogsGet401", typeof LogsGet401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof LogsGetParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof LogsGet200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"LogsGet401", typeof LogsGet401.Type>>;
  }
  /**
* List native paired clients
*/
readonly "listNativeClients": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListNativeClients200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListNativeClients401", typeof ListNativeClients401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListNativeClients200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListNativeClients401", typeof ListNativeClients401.Type>>;
  }
  /**
* One persisted write, not a loop (a mid-loop failure would half-empty the
* store), and every live native session those clients own is stopped.
* Idempotent, so 200 rather than the single unpair's 204/404: an empty store
* still succeeds, and `unpaired` tells the operator what it meant.
*/
readonly "unpairAllNativeClients": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UnpairAllNativeClients200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairAllNativeClients401", typeof UnpairAllNativeClients401.Type> | PunktfunkError<"UnpairAllNativeClients500", typeof UnpairAllNativeClients500.Type> | PunktfunkError<"UnpairAllNativeClients503", typeof UnpairAllNativeClients503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof UnpairAllNativeClients200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairAllNativeClients401", typeof UnpairAllNativeClients401.Type> | PunktfunkError<"UnpairAllNativeClients500", typeof UnpairAllNativeClients500.Type> | PunktfunkError<"UnpairAllNativeClients503", typeof UnpairAllNativeClients503.Type>>;
  }
  /**
* Unpair a native client
*/
readonly "unpairNativeClient": {
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairNativeClient401", typeof UnpairNativeClient401.Type> | PunktfunkError<"UnpairNativeClient404", typeof UnpairNativeClient404.Type> | PunktfunkError<"UnpairNativeClient503", typeof UnpairNativeClient503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnpairNativeClient401", typeof UnpairNativeClient401.Type> | PunktfunkError<"UnpairNativeClient404", typeof UnpairNativeClient404.Type> | PunktfunkError<"UnpairNativeClient503", typeof UnpairNativeClient503.Type>>;
  }
  /**
* Partial edit of grants/expiry. Omitted fields keep their current value;
* live sessions pick it up immediately. 404 if the fingerprint is not paired
* — this is not a pair path.
*/
readonly "updateNativeClientAccess": {
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly payload: typeof UpdateNativeClientAccessRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UpdateNativeClientAccess200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateNativeClientAccess400", typeof UpdateNativeClientAccess400.Type> | PunktfunkError<"UpdateNativeClientAccess401", typeof UpdateNativeClientAccess401.Type> | PunktfunkError<"UpdateNativeClientAccess404", typeof UpdateNativeClientAccess404.Type> | PunktfunkError<"UpdateNativeClientAccess500", typeof UpdateNativeClientAccess500.Type> | PunktfunkError<"UpdateNativeClientAccess503", typeof UpdateNativeClientAccess503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(fingerprint: string, options: { readonly payload: typeof UpdateNativeClientAccessRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof UpdateNativeClientAccess200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateNativeClientAccess400", typeof UpdateNativeClientAccess400.Type> | PunktfunkError<"UpdateNativeClientAccess401", typeof UpdateNativeClientAccess401.Type> | PunktfunkError<"UpdateNativeClientAccess404", typeof UpdateNativeClientAccess404.Type> | PunktfunkError<"UpdateNativeClientAccess500", typeof UpdateNativeClientAccess500.Type> | PunktfunkError<"UpdateNativeClientAccess503", typeof UpdateNativeClientAccess503.Type>>;
  }
  /**
* Poll while armed to show the PIN and countdown. `enabled: false` means
* this process runs no native plane.
*/
readonly "getNativePairing": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetNativePairing200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetNativePairing401", typeof GetNativePairing401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetNativePairing200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetNativePairing401", typeof GetNativePairing401.Type>>;
  }
  /**
* Disarm native pairing
*/
readonly "disarmNativePairing": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DisarmNativePairing401", typeof DisarmNativePairing401.Type> | PunktfunkError<"DisarmNativePairing503", typeof DisarmNativePairing503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DisarmNativePairing401", typeof DisarmNativePairing401.Type> | PunktfunkError<"DisarmNativePairing503", typeof DisarmNativePairing503.Type>>;
  }
  /**
* Opens a window and mints a PIN. `grants` / `expires_in_secs` apply to
* whichever device completes the ceremony.
*/
readonly "armNativePairing": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ArmNativePairingRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ArmNativePairing200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ArmNativePairing400", typeof ArmNativePairing400.Type> | PunktfunkError<"ArmNativePairing401", typeof ArmNativePairing401.Type> | PunktfunkError<"ArmNativePairing409", typeof ArmNativePairing409.Type> | PunktfunkError<"ArmNativePairing503", typeof ArmNativePairing503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ArmNativePairingRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ArmNativePairing200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ArmNativePairing400", typeof ArmNativePairing400.Type> | PunktfunkError<"ArmNativePairing401", typeof ArmNativePairing401.Type> | PunktfunkError<"ArmNativePairing409", typeof ArmNativePairing409.Type> | PunktfunkError<"ArmNativePairing503", typeof ArmNativePairing503.Type>>;
  }
  /**
* Unpaired knocks while pairing is required. Approve to pair without a PIN.
* Entries expire after ~10 minutes.
*/
readonly "listPendingDevices": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListPendingDevices200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPendingDevices401", typeof ListPendingDevices401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListPendingDevices200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPendingDevices401", typeof ListPendingDevices401.Type>>;
  }
  /**
* Pairs the fingerprint immediately (no PIN). `{}` keeps the knock name and
* stored access (full/permanent on first pairing). The response is the stored
* record, not necessarily this request's inputs.
*/
readonly "approvePendingDevice": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof ApprovePendingDeviceRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ApprovePendingDevice200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ApprovePendingDevice400", typeof ApprovePendingDevice400.Type> | PunktfunkError<"ApprovePendingDevice401", typeof ApprovePendingDevice401.Type> | PunktfunkError<"ApprovePendingDevice404", typeof ApprovePendingDevice404.Type> | PunktfunkError<"ApprovePendingDevice409", typeof ApprovePendingDevice409.Type> | PunktfunkError<"ApprovePendingDevice500", typeof ApprovePendingDevice500.Type> | PunktfunkError<"ApprovePendingDevice503", typeof ApprovePendingDevice503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof ApprovePendingDeviceRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ApprovePendingDevice200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ApprovePendingDevice400", typeof ApprovePendingDevice400.Type> | PunktfunkError<"ApprovePendingDevice401", typeof ApprovePendingDevice401.Type> | PunktfunkError<"ApprovePendingDevice404", typeof ApprovePendingDevice404.Type> | PunktfunkError<"ApprovePendingDevice409", typeof ApprovePendingDevice409.Type> | PunktfunkError<"ApprovePendingDevice500", typeof ApprovePendingDevice500.Type> | PunktfunkError<"ApprovePendingDevice503", typeof ApprovePendingDevice503.Type>>;
  }
  /**
* Drops the request. Not a blocklist — the next attempt knocks again.
*/
readonly "denyPendingDevice": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DenyPendingDevice401", typeof DenyPendingDevice401.Type> | PunktfunkError<"DenyPendingDevice404", typeof DenyPendingDevice404.Type> | PunktfunkError<"DenyPendingDevice503", typeof DenyPendingDevice503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DenyPendingDevice401", typeof DenyPendingDevice401.Type> | PunktfunkError<"DenyPendingDevice404", typeof DenyPendingDevice404.Type> | PunktfunkError<"DenyPendingDevice503", typeof DenyPendingDevice503.Type>>;
  }
  /**
* Poll this to know when to prompt for the PIN Moonlight displays.
*/
readonly "getPairingStatus": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPairingStatus200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPairingStatus401", typeof GetPairingStatus401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPairingStatus200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPairingStatus401", typeof GetPairingStatus401.Type>>;
  }
  /**
* Completes the out-of-band half of the handshake.
*/
readonly "submitPairingPin": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SubmitPairingPinRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SubmitPairingPin400", typeof SubmitPairingPin400.Type> | PunktfunkError<"SubmitPairingPin401", typeof SubmitPairingPin401.Type> | PunktfunkError<"SubmitPairingPin409", typeof SubmitPairingPin409.Type> | PunktfunkError<"SubmitPairingPin415", typeof SubmitPairingPin415.Type> | PunktfunkError<"SubmitPairingPin422", typeof SubmitPairingPin422.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SubmitPairingPinRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SubmitPairingPin400", typeof SubmitPairingPin400.Type> | PunktfunkError<"SubmitPairingPin401", typeof SubmitPairingPin401.Type> | PunktfunkError<"SubmitPairingPin409", typeof SubmitPairingPin409.Type> | PunktfunkError<"SubmitPairingPin415", typeof SubmitPairingPin415.Type> | PunktfunkError<"SubmitPairingPin422", typeof SubmitPairingPin422.Type>>;
  }
  /**
* Admin lane only: grants, pending requests, and denials across all plugins.
*/
readonly "getPluginAccess": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPluginAccess200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginAccess401", typeof GetPluginAccess401.Type> | PunktfunkError<"GetPluginAccess403", typeof GetPluginAccess403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPluginAccess200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginAccess401", typeof GetPluginAccess401.Type> | PunktfunkError<"GetPluginAccess403", typeof GetPluginAccess403.Type>>;
  }
  /**
* `mkdir` makes the parents too. `remove` takes a file, or a folder with everything in it; a
* missing path is fine. `rename` needs both ends in write grants. The grant's own folder is
* never moved or removed.
*/
readonly "changePluginNet": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ChangePluginNetRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ChangePluginNet400", typeof ChangePluginNet400.Type> | PunktfunkError<"ChangePluginNet401", typeof ChangePluginNet401.Type> | PunktfunkError<"ChangePluginNet403", typeof ChangePluginNet403.Type> | PunktfunkError<"ChangePluginNet404", typeof ChangePluginNet404.Type> | PunktfunkError<"ChangePluginNet503", typeof ChangePluginNet503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ChangePluginNetRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ChangePluginNet400", typeof ChangePluginNet400.Type> | PunktfunkError<"ChangePluginNet401", typeof ChangePluginNet401.Type> | PunktfunkError<"ChangePluginNet403", typeof ChangePluginNet403.Type> | PunktfunkError<"ChangePluginNet404", typeof ChangePluginNet404.Type> | PunktfunkError<"ChangePluginNet503", typeof ChangePluginNet503.Type>>;
  }
  /**
* At most 8 MiB from `offset`. `x-pf-size` carries the file's size on every answer; from the end
* on, or with `length` 0, the body is empty.
*/
readonly "readPluginNetFile": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof ReadPluginNetFileParams.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<Uint8Array, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReadPluginNetFile400", typeof ReadPluginNetFile400.Type> | PunktfunkError<"ReadPluginNetFile401", typeof ReadPluginNetFile401.Type> | PunktfunkError<"ReadPluginNetFile403", typeof ReadPluginNetFile403.Type> | PunktfunkError<"ReadPluginNetFile404", typeof ReadPluginNetFile404.Type> | PunktfunkError<"ReadPluginNetFile503", typeof ReadPluginNetFile503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof ReadPluginNetFileParams.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<Uint8Array, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReadPluginNetFile400", typeof ReadPluginNetFile400.Type> | PunktfunkError<"ReadPluginNetFile401", typeof ReadPluginNetFile401.Type> | PunktfunkError<"ReadPluginNetFile403", typeof ReadPluginNetFile403.Type> | PunktfunkError<"ReadPluginNetFile404", typeof ReadPluginNetFile404.Type> | PunktfunkError<"ReadPluginNetFile503", typeof ReadPluginNetFile503.Type>>;
  }
  /**
* At most 8 MiB from `offset`. `x-pf-size` carries the file's size on every answer; from the end
* on, or with `length` 0, the body is empty.
*/
readonly "readPluginNetFileStream": (options: { readonly params: typeof ReadPluginNetFileParams.Encoded }) => Stream.Stream<Uint8Array, HttpClientError.HttpClientError>
  /**
* A body of at most 8 MiB. `offset` 0 creates the file or empties it first, an empty body
* included; any other offset must equal the file's size. A caller owns atomicity: write
* `x.part`, then rename it.
*/
readonly "writePluginNetFile": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof WritePluginNetFileParams.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof WritePluginNetFile200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"WritePluginNetFile400", typeof WritePluginNetFile400.Type> | PunktfunkError<"WritePluginNetFile401", typeof WritePluginNetFile401.Type> | PunktfunkError<"WritePluginNetFile403", typeof WritePluginNetFile403.Type> | PunktfunkError<"WritePluginNetFile404", typeof WritePluginNetFile404.Type> | PunktfunkError<"WritePluginNetFile409", typeof WritePluginNetFile409.Type> | PunktfunkError<"WritePluginNetFile413", typeof WritePluginNetFile413.Type> | PunktfunkError<"WritePluginNetFile503", typeof WritePluginNetFile503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof WritePluginNetFileParams.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof WritePluginNetFile200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"WritePluginNetFile400", typeof WritePluginNetFile400.Type> | PunktfunkError<"WritePluginNetFile401", typeof WritePluginNetFile401.Type> | PunktfunkError<"WritePluginNetFile403", typeof WritePluginNetFile403.Type> | PunktfunkError<"WritePluginNetFile404", typeof WritePluginNetFile404.Type> | PunktfunkError<"WritePluginNetFile409", typeof WritePluginNetFile409.Type> | PunktfunkError<"WritePluginNetFile413", typeof WritePluginNetFile413.Type> | PunktfunkError<"WritePluginNetFile503", typeof WritePluginNetFile503.Type>>;
  }
  /**
* `path` and what lies below it, depth first, as the person signed in on the host sees it.
* Files and folders only: a link or reparse point is neither listed nor followed, and a folder
* that can't be read lists nothing. At most 200 000 entries and 32 MiB of paths, then
* `truncated`.
*/
readonly "getPluginNetTree": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof GetPluginNetTreeParams.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPluginNetTree200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginNetTree400", typeof GetPluginNetTree400.Type> | PunktfunkError<"GetPluginNetTree401", typeof GetPluginNetTree401.Type> | PunktfunkError<"GetPluginNetTree403", typeof GetPluginNetTree403.Type> | PunktfunkError<"GetPluginNetTree404", typeof GetPluginNetTree404.Type> | PunktfunkError<"GetPluginNetTree503", typeof GetPluginNetTree503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof GetPluginNetTreeParams.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof GetPluginNetTree200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginNetTree400", typeof GetPluginNetTree400.Type> | PunktfunkError<"GetPluginNetTree401", typeof GetPluginNetTree401.Type> | PunktfunkError<"GetPluginNetTree403", typeof GetPluginNetTree403.Type> | PunktfunkError<"GetPluginNetTree404", typeof GetPluginNetTree404.Type> | PunktfunkError<"GetPluginNetTree503", typeof GetPluginNetTree503.Type>>;
  }
  /**
* Grants, pending requests, and denials for the calling plugin only.
*/
readonly "getPluginAccessRequests": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPluginAccessRequests200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginAccessRequests401", typeof GetPluginAccessRequests401.Type> | PunktfunkError<"GetPluginAccessRequests403", typeof GetPluginAccessRequests403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPluginAccessRequests200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginAccessRequests401", typeof GetPluginAccessRequests401.Type> | PunktfunkError<"GetPluginAccessRequests403", typeof GetPluginAccessRequests403.Type>>;
  }
  /**
* Each path is validated against the real filesystem before it becomes a row the operator
* sees: `granted` (already reachable), `pending`, `denied` (a sticky no), or `refused:<rule>`.
*/
readonly "requestPluginAccess": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof RequestPluginAccessRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof RequestPluginAccess200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RequestPluginAccess401", typeof RequestPluginAccess401.Type> | PunktfunkError<"RequestPluginAccess403", typeof RequestPluginAccess403.Type> | PunktfunkError<"RequestPluginAccess500", typeof RequestPluginAccess500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof RequestPluginAccessRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof RequestPluginAccess200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RequestPluginAccess401", typeof RequestPluginAccess401.Type> | PunktfunkError<"RequestPluginAccess403", typeof RequestPluginAccess403.Type> | PunktfunkError<"RequestPluginAccess500", typeof RequestPluginAccess500.Type>>;
  }
  /**
* `allow` turns a pending request into a grant (the platform ACL lands first, so a failed
* grant stores nothing), or with `write` set grants a path the operator handed over, on
* behalf of `form` when named; `deny` remembers the no; `forget` removes a grant or denial.
* A folder that takes longer answers 202 and lists its walk until the record lands. On a seat
* host the grant is for its own runner: a folder the seat's account can't list is refused, and
* on Windows that account places the folder's access. On a person's own account only that person
* decides, and an emulator or core install is refused, as it is to a Windows seat's person. A
* network folder is checked as the person signed in on the host, and a share that stays silent
* past the wait answers 503, never 202.
*/
readonly "decidePluginAccess": {
    <Config extends OperationConfig | undefined = undefined>(plugin: string, options: { readonly payload: typeof DecidePluginAccessRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof DecidePluginAccess200.Type | typeof DecidePluginAccess202.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DecidePluginAccess400", typeof DecidePluginAccess400.Type> | PunktfunkError<"DecidePluginAccess401", typeof DecidePluginAccess401.Type> | PunktfunkError<"DecidePluginAccess403", typeof DecidePluginAccess403.Type> | PunktfunkError<"DecidePluginAccess404", typeof DecidePluginAccess404.Type> | PunktfunkError<"DecidePluginAccess500", typeof DecidePluginAccess500.Type> | PunktfunkError<"DecidePluginAccess503", typeof DecidePluginAccess503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(plugin: string, options: { readonly payload: typeof DecidePluginAccessRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof DecidePluginAccess200.Type | typeof DecidePluginAccess202.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DecidePluginAccess400", typeof DecidePluginAccess400.Type> | PunktfunkError<"DecidePluginAccess401", typeof DecidePluginAccess401.Type> | PunktfunkError<"DecidePluginAccess403", typeof DecidePluginAccess403.Type> | PunktfunkError<"DecidePluginAccess404", typeof DecidePluginAccess404.Type> | PunktfunkError<"DecidePluginAccess500", typeof DecidePluginAccess500.Type> | PunktfunkError<"DecidePluginAccess503", typeof DecidePluginAccess503.Type>>;
  }
  /**
* `keep` is every path the form still holds. Each grant the form holds outside it loses the
* form, and a grant only forms made goes with its last one. The operator's own grants stay.
*/
readonly "releasePluginAccess": {
    <Config extends OperationConfig | undefined = undefined>(plugin: string, options: { readonly payload: typeof ReleasePluginAccessRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ReleasePluginAccess200.Type | typeof ReleasePluginAccess202.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReleasePluginAccess400", typeof ReleasePluginAccess400.Type> | PunktfunkError<"ReleasePluginAccess401", typeof ReleasePluginAccess401.Type> | PunktfunkError<"ReleasePluginAccess403", typeof ReleasePluginAccess403.Type> | PunktfunkError<"ReleasePluginAccess500", typeof ReleasePluginAccess500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(plugin: string, options: { readonly payload: typeof ReleasePluginAccessRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ReleasePluginAccess200.Type | typeof ReleasePluginAccess202.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ReleasePluginAccess400", typeof ReleasePluginAccess400.Type> | PunktfunkError<"ReleasePluginAccess401", typeof ReleasePluginAccess401.Type> | PunktfunkError<"ReleasePluginAccess403", typeof ReleasePluginAccess403.Type> | PunktfunkError<"ReleasePluginAccess500", typeof ReleasePluginAccess500.Type>>;
  }
  /**
* Live, secret-free directory. The console fetches the secret separately, server-side.
*/
readonly "listPlugins": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListPlugins200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPlugins401", typeof ListPlugins401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListPlugins200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPlugins401", typeof ListPlugins401.Type>>;
  }
  /**
* Plugins are not host children — their output never hits the host `tracing` subscriber. Lines
* share the host ring as `plugin:<source>` so `GET /logs` needs no second cursor.
*/
readonly "ingestPluginLogs": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof IngestPluginLogsRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"IngestPluginLogs400", typeof IngestPluginLogs400.Type> | PunktfunkError<"IngestPluginLogs401", typeof IngestPluginLogs401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof IngestPluginLogsRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"IngestPluginLogs400", typeof IngestPluginLogs400.Type> | PunktfunkError<"IngestPluginLogs401", typeof IngestPluginLogs401.Type>>;
  }
  /**
* Idempotent lease renew (~30 s). Emits `plugins.changed` only when an operator-visible field
* changed; a pure renewal is silent.
*/
readonly "registerPlugin": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof RegisterPluginRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RegisterPlugin400", typeof RegisterPlugin400.Type> | PunktfunkError<"RegisterPlugin401", typeof RegisterPlugin401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof RegisterPluginRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RegisterPlugin400", typeof RegisterPlugin400.Type> | PunktfunkError<"RegisterPlugin401", typeof RegisterPlugin401.Type>>;
  }
  /**
* Immediate remove (SDK finalizer on SIGTERM). Emits `plugins.changed` only for a live entry;
* unknown/expired is a silent 204.
*/
readonly "deregisterPlugin": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeregisterPlugin401", typeof DeregisterPlugin401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeregisterPlugin401", typeof DeregisterPlugin401.Type>>;
  }
  /**
* Server-side `{port, secret}` for the console proxy. The console BFF denylists this from the
* browser.
*/
readonly "getPluginUiCredential": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPluginUiCredential200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginUiCredential401", typeof GetPluginUiCredential401.Type> | PunktfunkError<"GetPluginUiCredential404", typeof GetPluginUiCredential404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPluginUiCredential200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginUiCredential401", typeof GetPluginUiCredential401.Type> | PunktfunkError<"GetPluginUiCredential404", typeof GetPluginUiCredential404.Type>>;
  }
  /**
* `Upgrade: punktfunk-ui` from the plugin, on its own pipe. The connection is kept for the
* console's next request to the plugin's page, which the host sends down it as plain HTTP.
*/
readonly "attachPluginUi": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"AttachPluginUi400", typeof AttachPluginUi400.Type> | PunktfunkError<"AttachPluginUi401", typeof AttachPluginUi401.Type> | PunktfunkError<"AttachPluginUi403", typeof AttachPluginUi403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"AttachPluginUi400", typeof AttachPluginUi400.Type> | PunktfunkError<"AttachPluginUi401", typeof AttachPluginUi401.Type> | PunktfunkError<"AttachPluginUi403", typeof AttachPluginUi403.Type>>;
  }
  /**
* On the plugin lane each row is `id`, `display_name`, `avatar`, `owner` (the box's own
* session) and `shared` (plays on the owner's desktop, with no seat of its own) alone.
*/
readonly "listProfiles": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListProfiles200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListProfiles401", typeof ListProfiles401.Type> | PunktfunkError<"ListProfiles404", typeof ListProfiles404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListProfiles200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListProfiles401", typeof ListProfiles401.Type> | PunktfunkError<"ListProfiles404", typeof ListProfiles404.Type>>;
  }
  /**
* A seat profile (the default) gets a desktop of its own, whose account is made here, or runs
* on `seat_account`, an existing account, once `seat_password` is its password: a local account
* on Windows Server, a person's own login on a Linux door. A Linux row never starts while that
* person sits at the machine, and the host keeps no password. One with `seat: false` plays the
* box's own session under its own name. A seat needs seats on (Windows) or the door (Linux).
*/
readonly "createProfile": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateProfileRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof CreateProfile201.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateProfile400", typeof CreateProfile400.Type> | PunktfunkError<"CreateProfile401", typeof CreateProfile401.Type> | PunktfunkError<"CreateProfile409", typeof CreateProfile409.Type> | PunktfunkError<"CreateProfile422", typeof CreateProfile422.Type> | PunktfunkError<"CreateProfile429", typeof CreateProfile429.Type> | PunktfunkError<"CreateProfile503", typeof CreateProfile503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof CreateProfileRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof CreateProfile201.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"CreateProfile400", typeof CreateProfile400.Type> | PunktfunkError<"CreateProfile401", typeof CreateProfile401.Type> | PunktfunkError<"CreateProfile409", typeof CreateProfile409.Type> | PunktfunkError<"CreateProfile422", typeof CreateProfile422.Type> | PunktfunkError<"CreateProfile429", typeof CreateProfile429.Type> | PunktfunkError<"CreateProfile503", typeof CreateProfile503.Type>>;
  }
  /**
* Where a device that names no profile lands
*/
readonly "setDefaultProfile": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDefaultProfileRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDefaultProfile401", typeof SetDefaultProfile401.Type> | PunktfunkError<"SetDefaultProfile404", typeof SetDefaultProfile404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDefaultProfileRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDefaultProfile401", typeof SetDefaultProfile401.Type> | PunktfunkError<"SetDefaultProfile404", typeof SetDefaultProfile404.Type>>;
  }
  /**
* The supervisor's own report: Windows, Remote Desktop, the seat display driver, Steam, and
* each seat's account, Steam, state and ports, each row one sentence with the next move.
* Admin lane only.
*/
readonly "getSeatsDoctor": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetSeatsDoctor200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetSeatsDoctor401", typeof GetSeatsDoctor401.Type> | PunktfunkError<"GetSeatsDoctor409", typeof GetSeatsDoctor409.Type> | PunktfunkError<"GetSeatsDoctor503", typeof GetSeatsDoctor503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetSeatsDoctor200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetSeatsDoctor401", typeof GetSeatsDoctor401.Type> | PunktfunkError<"GetSeatsDoctor409", typeof GetSeatsDoctor409.Type> | PunktfunkError<"GetSeatsDoctor503", typeof GetSeatsDoctor503.Type>>;
  }
  /**
* Linux. On moves the box's host to a system service that runs from boot, places every connect
* on a seat of the box and keeps the box's files in `/var/lib/punktfunk`; the owner plays on a
* seat of their own. Off hands the door's own settings to the owner's host, then puts the files
* and the host back. The answer is 202 once the switch is
* queued: the console reloads and polls `GET /host`, whose `door` says which host answers. The
* owner's user must be in the `punktfunk-update` group. Admin lane only.
*/
readonly "setDoor": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDoorRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDoor401", typeof SetDoor401.Type> | PunktfunkError<"SetDoor403", typeof SetDoor403.Type> | PunktfunkError<"SetDoor409", typeof SetDoor409.Type> | PunktfunkError<"SetDoor502", typeof SetDoor502.Type> | PunktfunkError<"SetDoor503", typeof SetDoor503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetDoorRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDoor401", typeof SetDoor401.Type> | PunktfunkError<"SetDoor403", typeof SetDoor403.Type> | PunktfunkError<"SetDoor409", typeof SetDoor409.Type> | PunktfunkError<"SetDoor502", typeof SetDoor502.Type> | PunktfunkError<"SetDoor503", typeof SetDoor503.Type>>;
  }
  /**
* The profiles the asking device may open, the owner first, and the locked ones that take a
* PIN; the console lists every profile. A client shows this as its picker. Each row's `unlock`
* says what the asking device sends with its connect: a profile on a person's own Linux account
* needs the account's password, or a key proof from a device that enrolled one, until the
* device is signed in to its running desktop; a locked profile whose list lacks the device
* needs its PIN. `person` marks the rows whose own library view this device may change now.
*/
readonly "enumerateProfiles": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof EnumerateProfiles200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"EnumerateProfiles401", typeof EnumerateProfiles401.Type> | PunktfunkError<"EnumerateProfiles404", typeof EnumerateProfiles404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof EnumerateProfiles200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"EnumerateProfiles401", typeof EnumerateProfiles401.Type> | PunktfunkError<"EnumerateProfiles404", typeof EnumerateProfiles404.Type>>;
  }
  /**
* Every game controller plugged into the PC or connected to it over Bluetooth that can be given
* to a profile, and every one a profile holds, connected or not. A keyboard, a mouse or any
* other device is never listed.
* A host that can't give controllers away answers `supported: false`. Admin lane only.
*/
readonly "listDeskPads": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListDeskPads200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListDeskPads401", typeof ListDeskPads401.Type> | PunktfunkError<"ListDeskPads503", typeof ListDeskPads503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListDeskPads200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListDeskPads401", typeof ListDeskPads401.Type> | PunktfunkError<"ListDeskPads503", typeof ListDeskPads503.Type>>;
  }
  /**
* With a profile: only that profile's seat sees the controller, from its next start or at once
* when it runs, and this PC's own desktop and every other seat stop seeing it. With `null`: it
* plays at this PC's desktop again. Either way the controller reconnects once. A controller a
* profile holds stays that profile's while it is unplugged or off; giving one away needs it
* plugged in or connected. Answers the list as it is after. Admin lane only.
*/
readonly "setDeskPadHolder": {
    <Config extends OperationConfig | undefined = undefined>(key: string, options: { readonly payload: typeof SetDeskPadHolderRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetDeskPadHolder200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDeskPadHolder400", typeof SetDeskPadHolder400.Type> | PunktfunkError<"SetDeskPadHolder401", typeof SetDeskPadHolder401.Type> | PunktfunkError<"SetDeskPadHolder404", typeof SetDeskPadHolder404.Type> | PunktfunkError<"SetDeskPadHolder409", typeof SetDeskPadHolder409.Type> | PunktfunkError<"SetDeskPadHolder503", typeof SetDeskPadHolder503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(key: string, options: { readonly payload: typeof SetDeskPadHolderRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetDeskPadHolder200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDeskPadHolder400", typeof SetDeskPadHolder400.Type> | PunktfunkError<"SetDeskPadHolder401", typeof SetDeskPadHolder401.Type> | PunktfunkError<"SetDeskPadHolder404", typeof SetDeskPadHolder404.Type> | PunktfunkError<"SetDeskPadHolder409", typeof SetDeskPadHolder409.Type> | PunktfunkError<"SetDeskPadHolder503", typeof SetDeskPadHolder503.Type>>;
  }
  /**
* The console shows the name in place of what the hardware calls itself. `null` or a blank
* name goes back to the hardware's. Who uses the controller doesn't change. The controller must
* be in the list. Answers the list as it is after. Admin lane only.
*/
readonly "setDeskPadLabel": {
    <Config extends OperationConfig | undefined = undefined>(key: string, options: { readonly payload: typeof SetDeskPadLabelRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetDeskPadLabel200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDeskPadLabel400", typeof SetDeskPadLabel400.Type> | PunktfunkError<"SetDeskPadLabel401", typeof SetDeskPadLabel401.Type> | PunktfunkError<"SetDeskPadLabel409", typeof SetDeskPadLabel409.Type> | PunktfunkError<"SetDeskPadLabel500", typeof SetDeskPadLabel500.Type> | PunktfunkError<"SetDeskPadLabel503", typeof SetDeskPadLabel503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(key: string, options: { readonly payload: typeof SetDeskPadLabelRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetDeskPadLabel200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetDeskPadLabel400", typeof SetDeskPadLabel400.Type> | PunktfunkError<"SetDeskPadLabel401", typeof SetDeskPadLabel401.Type> | PunktfunkError<"SetDeskPadLabel409", typeof SetDeskPadLabel409.Type> | PunktfunkError<"SetDeskPadLabel500", typeof SetDeskPadLabel500.Type> | PunktfunkError<"SetDeskPadLabel503", typeof SetDeskPadLabel503.Type>>;
  }
  /**
* Windows reports whether the box's seats are on and what turning them on needs: Windows
* Server, the Remote Desktop Session Host role, licensing and a graphics card. A Linux door
* reports its supervisor's checks with `platform: linux`. Other hosts answer `enabled: false`
* with `platform: other`. Admin lane only.
*/
readonly "getSeating": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetSeating200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetSeating401", typeof GetSeating401.Type> | PunktfunkError<"GetSeating503", typeof GetSeating503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetSeating200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetSeating401", typeof GetSeating401.Type> | PunktfunkError<"GetSeating503", typeof GetSeating503.Type>>;
  }
  /**
* On runs the checks, installs the seat display driver, turns Remote Desktop on for this
* machine and records its certificate. With `prepare` it first installs the Session Host role
* and sets licensing to Per User where they are missing. A check that fails changes nothing:
* the answer is 200 with `enabled: false` and the failed check as an `error`. The driver
* replaces the display of every Remote Desktop session on the machine. Off stops every seat,
* keeps their accounts and restores what on changed. Admin lane only.
*/
readonly "setSeating": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetSeatingRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetSeating200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSeating401", typeof SetSeating401.Type> | PunktfunkError<"SetSeating409", typeof SetSeating409.Type> | PunktfunkError<"SetSeating503", typeof SetSeating503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetSeatingRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetSeating200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSeating401", typeof SetSeating401.Type> | PunktfunkError<"SetSeating409", typeof SetSeating409.Type> | PunktfunkError<"SetSeating503", typeof SetSeating503.Type>>;
  }
  /**
* The enabled local Windows accounts on this PC that no profile holds: none a seat signs in to,
* none a take-turns profile uses, none of punktfunk's own seat accounts. Empty on every other
* OS. The console's **Add profile** reads this for **Own account (take turns)** and for **Own
* desktop** on an existing account.
*/
readonly "windowsAccounts": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof WindowsAccounts200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"WindowsAccounts401", typeof WindowsAccounts401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof WindowsAccounts200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"WindowsAccounts401", typeof WindowsAccounts401.Type>>;
  }
  /**
* `seat_password` gives a seat on an existing Windows account that account's new password.
* The seat supervisor checks it with Windows before it keeps it, then the rest applies.
*/
readonly "updateProfile": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof UpdateProfileRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UpdateProfile200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateProfile400", typeof UpdateProfile400.Type> | PunktfunkError<"UpdateProfile401", typeof UpdateProfile401.Type> | PunktfunkError<"UpdateProfile404", typeof UpdateProfile404.Type> | PunktfunkError<"UpdateProfile409", typeof UpdateProfile409.Type> | PunktfunkError<"UpdateProfile503", typeof UpdateProfile503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof UpdateProfileRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof UpdateProfile200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UpdateProfile400", typeof UpdateProfile400.Type> | PunktfunkError<"UpdateProfile401", typeof UpdateProfile401.Type> | PunktfunkError<"UpdateProfile404", typeof UpdateProfile404.Type> | PunktfunkError<"UpdateProfile409", typeof UpdateProfile409.Type> | PunktfunkError<"UpdateProfile503", typeof UpdateProfile503.Type>>;
  }
  /**
* Sessions playing as it end with `SEAT_UNAVAILABLE`. With `erase`, its Steam home and picture
* go too; without, the home stays. A Windows seat's account goes with its profile, and an
* existing account a seat signs in to is released and stays; removing either needs `erase`.
*/
readonly "deleteProfile": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof DeleteProfileParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteProfile401", typeof DeleteProfile401.Type> | PunktfunkError<"DeleteProfile404", typeof DeleteProfile404.Type> | PunktfunkError<"DeleteProfile409", typeof DeleteProfile409.Type> | PunktfunkError<"DeleteProfile503", typeof DeleteProfile503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof DeleteProfileParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteProfile401", typeof DeleteProfile401.Type> | PunktfunkError<"DeleteProfile404", typeof DeleteProfile404.Type> | PunktfunkError<"DeleteProfile409", typeof DeleteProfile409.Type> | PunktfunkError<"DeleteProfile503", typeof DeleteProfile503.Type>>;
  }
  /**
* The stored image with an `ETag` of its bytes; a request whose `If-None-Match` names that tag
* gets 304 with no body.
*/
readonly "getProfileAvatar": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof GetProfileAvatarParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<Uint8Array | void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetProfileAvatar401", typeof GetProfileAvatar401.Type> | PunktfunkError<"GetProfileAvatar404", typeof GetProfileAvatar404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly params?: typeof GetProfileAvatarParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<Uint8Array | void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetProfileAvatar401", typeof GetProfileAvatar401.Type> | PunktfunkError<"GetProfileAvatar404", typeof GetProfileAvatar404.Type>>;
  }
  /**
* The stored image with an `ETag` of its bytes; a request whose `If-None-Match` names that tag
* gets 304 with no body.
*/
readonly "getProfileAvatarStream": (id: string, options: { readonly params?: typeof GetProfileAvatarParams.Encoded | undefined } | undefined) => Stream.Stream<Uint8Array, HttpClientError.HttpClientError>
  /**
* PNG, JPEG or WebP, at most 1 MiB. The console crops it square first.
*/
readonly "setProfileAvatar": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetProfileAvatar400", typeof SetProfileAvatar400.Type> | PunktfunkError<"SetProfileAvatar401", typeof SetProfileAvatar401.Type> | PunktfunkError<"SetProfileAvatar404", typeof SetProfileAvatar404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetProfileAvatar400", typeof SetProfileAvatar400.Type> | PunktfunkError<"SetProfileAvatar401", typeof SetProfileAvatar401.Type> | PunktfunkError<"SetProfileAvatar404", typeof SetProfileAvatar404.Type>>;
  }
  /**
* Remove a profile's picture
*/
readonly "deleteProfileAvatar": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteProfileAvatar401", typeof DeleteProfileAvatar401.Type> | PunktfunkError<"DeleteProfileAvatar404", typeof DeleteProfileAvatar404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeleteProfileAvatar401", typeof DeleteProfileAvatar401.Type> | PunktfunkError<"DeleteProfileAvatar404", typeof DeleteProfileAvatar404.Type>>;
  }
  /**
* For a profile on a person's own Linux account: each device that unlocked it, and how it gets
* back on. For any other profile: the devices its lock lets in, the same rows, kept while it is
* open. Admin lane only.
*/
readonly "listProfileDevices": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListProfileDevices200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListProfileDevices401", typeof ListProfileDevices401.Type> | PunktfunkError<"ListProfileDevices404", typeof ListProfileDevices404.Type> | PunktfunkError<"ListProfileDevices409", typeof ListProfileDevices409.Type> | PunktfunkError<"ListProfileDevices503", typeof ListProfileDevices503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListProfileDevices200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListProfileDevices401", typeof ListProfileDevices401.Type> | PunktfunkError<"ListProfileDevices404", typeof ListProfileDevices404.Type> | PunktfunkError<"ListProfileDevices409", typeof ListProfileDevices409.Type> | PunktfunkError<"ListProfileDevices503", typeof ListProfileDevices503.Type>>;
  }
  /**
* Puts a device paired with this host, Punktfunk or Moonlight, on the profile's list until it
* is signed out. Answers the list. Admin lane only.
*/
readonly "addProfileDevice": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof AddProfileDeviceRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof AddProfileDevice200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"AddProfileDevice400", typeof AddProfileDevice400.Type> | PunktfunkError<"AddProfileDevice401", typeof AddProfileDevice401.Type> | PunktfunkError<"AddProfileDevice404", typeof AddProfileDevice404.Type> | PunktfunkError<"AddProfileDevice409", typeof AddProfileDevice409.Type> | PunktfunkError<"AddProfileDevice422", typeof AddProfileDevice422.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof AddProfileDeviceRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof AddProfileDevice200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"AddProfileDevice400", typeof AddProfileDevice400.Type> | PunktfunkError<"AddProfileDevice401", typeof AddProfileDevice401.Type> | PunktfunkError<"AddProfileDevice404", typeof AddProfileDevice404.Type> | PunktfunkError<"AddProfileDevice409", typeof AddProfileDevice409.Type> | PunktfunkError<"AddProfileDevice422", typeof AddProfileDevice422.Type>>;
  }
  /**
* For a profile on a person's own Linux account: every device needs the account's password
* again and every unlock key is forgotten. For any other: its lock's list empties, and every
* session on it from a device off the list ends. Admin lane only.
*/
readonly "signOutProfileDevices": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SignOutProfileDevices401", typeof SignOutProfileDevices401.Type> | PunktfunkError<"SignOutProfileDevices404", typeof SignOutProfileDevices404.Type> | PunktfunkError<"SignOutProfileDevices409", typeof SignOutProfileDevices409.Type> | PunktfunkError<"SignOutProfileDevices503", typeof SignOutProfileDevices503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SignOutProfileDevices401", typeof SignOutProfileDevices401.Type> | PunktfunkError<"SignOutProfileDevices404", typeof SignOutProfileDevices404.Type> | PunktfunkError<"SignOutProfileDevices409", typeof SignOutProfileDevices409.Type> | PunktfunkError<"SignOutProfileDevices503", typeof SignOutProfileDevices503.Type>>;
  }
  /**
* For a profile on a person's own Linux account: the device needs the account's password again
* and its unlock key is forgotten. For any other: the device leaves its lock's list, and a
* session it plays there ends. Admin lane only.
*/
readonly "signOutProfileDevice": {
    <Config extends OperationConfig | undefined = undefined>(id: string, fingerprint: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SignOutProfileDevice400", typeof SignOutProfileDevice400.Type> | PunktfunkError<"SignOutProfileDevice401", typeof SignOutProfileDevice401.Type> | PunktfunkError<"SignOutProfileDevice404", typeof SignOutProfileDevice404.Type> | PunktfunkError<"SignOutProfileDevice409", typeof SignOutProfileDevice409.Type> | PunktfunkError<"SignOutProfileDevice503", typeof SignOutProfileDevice503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, fingerprint: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SignOutProfileDevice400", typeof SignOutProfileDevice400.Type> | PunktfunkError<"SignOutProfileDevice401", typeof SignOutProfileDevice401.Type> | PunktfunkError<"SignOutProfileDevice404", typeof SignOutProfileDevice404.Type> | PunktfunkError<"SignOutProfileDevice409", typeof SignOutProfileDevice409.Type> | PunktfunkError<"SignOutProfileDevice503", typeof SignOutProfileDevice503.Type>>;
  }
  /**
* Disconnects whoever plays there and keeps the seat running for the next connect.
*/
readonly "endProfileSession": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof EndProfileSession200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"EndProfileSession401", typeof EndProfileSession401.Type> | PunktfunkError<"EndProfileSession404", typeof EndProfileSession404.Type> | PunktfunkError<"EndProfileSession409", typeof EndProfileSession409.Type> | PunktfunkError<"EndProfileSession503", typeof EndProfileSession503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof EndProfileSession200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"EndProfileSession401", typeof EndProfileSession401.Type> | PunktfunkError<"EndProfileSession404", typeof EndProfileSession404.Type> | PunktfunkError<"EndProfileSession409", typeof EndProfileSession409.Type> | PunktfunkError<"EndProfileSession503", typeof EndProfileSession503.Type>>;
  }
  /**
* Whether it is locked, whether it has a PIN, and the wrong PINs counted against it. Its
* devices are `GET /profiles/{id}/devices`. Admin lane only.
*/
readonly "getProfileLock": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetProfileLock200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetProfileLock401", typeof GetProfileLock401.Type> | PunktfunkError<"GetProfileLock404", typeof GetProfileLock404.Type> | PunktfunkError<"GetProfileLock409", typeof GetProfileLock409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetProfileLock200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetProfileLock401", typeof GetProfileLock401.Type> | PunktfunkError<"GetProfileLock404", typeof GetProfileLock404.Type> | PunktfunkError<"GetProfileLock409", typeof GetProfileLock409.Type>>;
  }
  /**
* From now its list is exactly `devices`, paired devices, so a lock keeps the ones someone
* plays on, and with `pin` that is its PIN; a session from any other device ends. One step: on
* any refusal nothing changed. On a profile already locked it changes nothing and takes only
* devices the profile lets in and no PIN, so it never widens who opens it: the device and PIN
* routes change a locked profile. Admin lane only.
*/
readonly "lockProfile": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof LockProfileRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof LockProfile200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"LockProfile400", typeof LockProfile400.Type> | PunktfunkError<"LockProfile401", typeof LockProfile401.Type> | PunktfunkError<"LockProfile404", typeof LockProfile404.Type> | PunktfunkError<"LockProfile409", typeof LockProfile409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof LockProfileRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof LockProfile200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"LockProfile400", typeof LockProfile400.Type> | PunktfunkError<"LockProfile401", typeof LockProfile401.Type> | PunktfunkError<"LockProfile404", typeof LockProfile404.Type> | PunktfunkError<"LockProfile409", typeof LockProfile409.Type>>;
  }
  /**
* Every paired device opens it again. Its list and its PIN stay for the next lock. Admin lane
* only.
*/
readonly "unlockProfile": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UnlockProfile200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnlockProfile401", typeof UnlockProfile401.Type> | PunktfunkError<"UnlockProfile404", typeof UnlockProfile404.Type> | PunktfunkError<"UnlockProfile409", typeof UnlockProfile409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof UnlockProfile200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnlockProfile401", typeof UnlockProfile401.Type> | PunktfunkError<"UnlockProfile404", typeof UnlockProfile404.Type> | PunktfunkError<"UnlockProfile409", typeof UnlockProfile409.Type>>;
  }
  /**
* While it is locked, a device off its list opens it with this PIN, and the PIN puts it on the
* list. Replaces any PIN it had. Admin lane only.
*/
readonly "setProfilePin": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetProfilePinRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetProfilePin200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetProfilePin400", typeof SetProfilePin400.Type> | PunktfunkError<"SetProfilePin401", typeof SetProfilePin401.Type> | PunktfunkError<"SetProfilePin404", typeof SetProfilePin404.Type> | PunktfunkError<"SetProfilePin409", typeof SetProfilePin409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetProfilePinRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetProfilePin200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetProfilePin400", typeof SetProfilePin400.Type> | PunktfunkError<"SetProfilePin401", typeof SetProfilePin401.Type> | PunktfunkError<"SetProfilePin404", typeof SetProfilePin404.Type> | PunktfunkError<"SetProfilePin409", typeof SetProfilePin409.Type>>;
  }
  /**
* While it is locked, only the devices on its list open it. Admin lane only.
*/
readonly "clearProfilePin": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ClearProfilePin200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClearProfilePin401", typeof ClearProfilePin401.Type> | PunktfunkError<"ClearProfilePin404", typeof ClearProfilePin404.Type> | PunktfunkError<"ClearProfilePin409", typeof ClearProfilePin409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ClearProfilePin200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClearProfilePin401", typeof ClearProfilePin401.Type> | PunktfunkError<"ClearProfilePin404", typeof ClearProfilePin404.Type> | PunktfunkError<"ClearProfilePin409", typeof ClearProfilePin409.Type>>;
  }
  /**
* The console's **Start**: as `wake`, from the console. A profile on a person's own Linux
* account is refused: only its person's password at connect starts it.
*/
readonly "startProfileSeat": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StartProfileSeat200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StartProfileSeat401", typeof StartProfileSeat401.Type> | PunktfunkError<"StartProfileSeat404", typeof StartProfileSeat404.Type> | PunktfunkError<"StartProfileSeat409", typeof StartProfileSeat409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StartProfileSeat200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StartProfileSeat401", typeof StartProfileSeat401.Type> | PunktfunkError<"StartProfileSeat404", typeof StartProfileSeat404.Type> | PunktfunkError<"StartProfileSeat409", typeof StartProfileSeat409.Type>>;
  }
  /**
* Logs the seat off; whoever plays there is disconnected. The next pick starts it again.
*/
readonly "stopProfileSeat": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StopProfileSeat200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StopProfileSeat401", typeof StopProfileSeat401.Type> | PunktfunkError<"StopProfileSeat404", typeof StopProfileSeat404.Type> | PunktfunkError<"StopProfileSeat409", typeof StopProfileSeat409.Type> | PunktfunkError<"StopProfileSeat503", typeof StopProfileSeat503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StopProfileSeat200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StopProfileSeat401", typeof StopProfileSeat401.Type> | PunktfunkError<"StopProfileSeat404", typeof StopProfileSeat404.Type> | PunktfunkError<"StopProfileSeat409", typeof StopProfileSeat409.Type> | PunktfunkError<"StopProfileSeat503", typeof StopProfileSeat503.Type>>;
  }
  /**
* For a device that enrolled an unlock key: 32 random bytes for the key to sign, and what the
* signed message names, the seat id for a profile on a person's own Linux account or the
* profile id for a locked profile. It is good for one proof within two minutes, and a new one
* replaces it. A device without a key is refused; it unlocks with the account's password or the
* profile's PIN. Paired devices only.
*/
readonly "unlockChallenge": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UnlockChallenge200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnlockChallenge400", typeof UnlockChallenge400.Type> | PunktfunkError<"UnlockChallenge401", typeof UnlockChallenge401.Type> | PunktfunkError<"UnlockChallenge403", typeof UnlockChallenge403.Type> | PunktfunkError<"UnlockChallenge404", typeof UnlockChallenge404.Type> | PunktfunkError<"UnlockChallenge409", typeof UnlockChallenge409.Type> | PunktfunkError<"UnlockChallenge503", typeof UnlockChallenge503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof UnlockChallenge200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UnlockChallenge400", typeof UnlockChallenge400.Type> | PunktfunkError<"UnlockChallenge401", typeof UnlockChallenge401.Type> | PunktfunkError<"UnlockChallenge403", typeof UnlockChallenge403.Type> | PunktfunkError<"UnlockChallenge404", typeof UnlockChallenge404.Type> | PunktfunkError<"UnlockChallenge409", typeof UnlockChallenge409.Type> | PunktfunkError<"UnlockChallenge503", typeof UnlockChallenge503.Type>>;
  }
  /**
* Starts a stopped seat so the next connect lands in it, and answers at once with the seat
* `starting`; poll `enumerate` until it is `ready`. A profile with no seat to start only gets
* its row back. A paired device wakes the profile it lands in when it names none; any other
* needs its launch grant, and a locked one a device on its list. A profile on a person's own
* Linux account is never woken: its desktop starts when the connect brings the account's
* password.
*/
readonly "wakeProfile": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof WakeProfile200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"WakeProfile401", typeof WakeProfile401.Type> | PunktfunkError<"WakeProfile403", typeof WakeProfile403.Type> | PunktfunkError<"WakeProfile404", typeof WakeProfile404.Type> | PunktfunkError<"WakeProfile409", typeof WakeProfile409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof WakeProfile200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"WakeProfile401", typeof WakeProfile401.Type> | PunktfunkError<"WakeProfile403", typeof WakeProfile403.Type> | PunktfunkError<"WakeProfile404", typeof WakeProfile404.Type> | PunktfunkError<"WakeProfile409", typeof WakeProfile409.Type>>;
  }
  /**
* A deliberate stop: skip keep-alive linger and apply `game_on_session_end`.
*/
readonly "stopSession": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StopSessionParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StopSession401", typeof StopSession401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StopSessionParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StopSession401", typeof StopSession401.Type>>;
  }
  readonly "requestIdr": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RequestIdr401", typeof RequestIdr401.Type> | PunktfunkError<"RequestIdr409", typeof RequestIdr409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RequestIdr401", typeof RequestIdr401.Type> | PunktfunkError<"RequestIdr409", typeof RequestIdr409.Type>>;
  }
  /**
* What each session came to — mode, codec, bitrate, frames, bring-up, and why it ended
* — newest first, at most the last eight. `GET /diagnostics/export` with a session's `id`
* answers with its logs and its bitrate record.
* 
* A host that has not streamed since it started answers with an empty list.
*/
readonly "getRecentSessions": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetRecentSessions200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetRecentSessions401", typeof GetRecentSessions401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetRecentSessions200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetRecentSessions401", typeof GetRecentSessions401.Type>>;
  }
  readonly "getSessionSettings": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetSessionSettingsParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetSessionSettings200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetSessionSettings401", typeof GetSessionSettings401.Type> | PunktfunkError<"GetSessionSettings404", typeof GetSessionSettings404.Type> | PunktfunkError<"GetSessionSettings409", typeof GetSessionSettings409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof GetSessionSettingsParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetSessionSettings200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetSessionSettings401", typeof GetSessionSettings401.Type> | PunktfunkError<"GetSessionSettings404", typeof GetSessionSettings404.Type> | PunktfunkError<"GetSessionSettings409", typeof GetSessionSettings409.Type>>;
  }
  /**
* Persisted clamped. Takes effect on the next decision, including a session
* already streaming — policy is read at session end, not start. With `as`, the settings of
* that profile's own seat; a profile on the host's own desktop has none of its own. A paired
* device that is that locked profile's person may set them too.
*/
readonly "setSessionSettings": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof SetSessionSettingsParams.Encoded | undefined; readonly payload: typeof SetSessionSettingsRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetSessionSettings200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionSettings400", typeof SetSessionSettings400.Type> | PunktfunkError<"SetSessionSettings401", typeof SetSessionSettings401.Type> | PunktfunkError<"SetSessionSettings403", typeof SetSessionSettings403.Type> | PunktfunkError<"SetSessionSettings404", typeof SetSessionSettings404.Type> | PunktfunkError<"SetSessionSettings409", typeof SetSessionSettings409.Type> | PunktfunkError<"SetSessionSettings500", typeof SetSessionSettings500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof SetSessionSettingsParams.Encoded | undefined; readonly payload: typeof SetSessionSettingsRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetSessionSettings200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionSettings400", typeof SetSessionSettings400.Type> | PunktfunkError<"SetSessionSettings401", typeof SetSessionSettings401.Type> | PunktfunkError<"SetSessionSettings403", typeof SetSessionSettings403.Type> | PunktfunkError<"SetSessionSettings404", typeof SetSessionSettings404.Type> | PunktfunkError<"SetSessionSettings409", typeof SetSessionSettings409.Type> | PunktfunkError<"SetSessionSettings500", typeof SetSessionSettings500.Type>>;
  }
  /**
* Its seat plays with the box's Seat defaults again; the answer is what `GET` with the same
* `as` answers, `configured: false`. Dropping settings a profile never had is the same answer.
* `as` is required: the host's own settings are changed with `PUT`, never dropped. A paired
* device that is that locked profile's person may drop them too.
*/
readonly "clearSessionSettings": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof ClearSessionSettingsParams.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ClearSessionSettings200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClearSessionSettings400", typeof ClearSessionSettings400.Type> | PunktfunkError<"ClearSessionSettings401", typeof ClearSessionSettings401.Type> | PunktfunkError<"ClearSessionSettings403", typeof ClearSessionSettings403.Type> | PunktfunkError<"ClearSessionSettings404", typeof ClearSessionSettings404.Type> | PunktfunkError<"ClearSessionSettings409", typeof ClearSessionSettings409.Type> | PunktfunkError<"ClearSessionSettings500", typeof ClearSessionSettings500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params: typeof ClearSessionSettingsParams.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ClearSessionSettings200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ClearSessionSettings400", typeof ClearSessionSettings400.Type> | PunktfunkError<"ClearSessionSettings401", typeof ClearSessionSettings401.Type> | PunktfunkError<"ClearSessionSettings403", typeof ClearSessionSettings403.Type> | PunktfunkError<"ClearSessionSettings404", typeof ClearSessionSettings404.Type> | PunktfunkError<"ClearSessionSettings409", typeof ClearSessionSettings409.Type> | PunktfunkError<"ClearSessionSettings500", typeof ClearSessionSettings500.Type>>;
  }
  /**
* Same deliberate stop as `DELETE /session`, for the one id. Every other live
* session keeps streaming.
*/
readonly "stopOneSession": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StopOneSession401", typeof StopOneSession401.Type> | PunktfunkError<"StopOneSession404", typeof StopOneSession404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StopOneSession401", typeof StopOneSession401.Type> | PunktfunkError<"StopOneSession404", typeof StopOneSession404.Type>>;
  }
  /**
* Re-points the LIVE grant set — the mask the input thread already checks every
* event against — so a guest gets the pad, or loses it, without reconnecting.
* The pairing's stored access is untouched, and a later edit to it wins.
* 
* The ceiling is the pairing's own mask: what is asked for is ANDed with it, so this
* route can narrow or restore, never grant a device something it was not paired for.
* The applied mask comes back, which is how a caller sees the clamp.
*/
readonly "setSessionAccess": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetSessionAccessRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetSessionAccess200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionAccess400", typeof SetSessionAccess400.Type> | PunktfunkError<"SetSessionAccess401", typeof SetSessionAccess401.Type> | PunktfunkError<"SetSessionAccess404", typeof SetSessionAccess404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetSessionAccessRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetSessionAccess200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionAccess400", typeof SetSessionAccess400.Type> | PunktfunkError<"SetSessionAccess401", typeof SetSessionAccess401.Type> | PunktfunkError<"SetSessionAccess404", typeof SetSessionAccess404.Type>>;
  }
  /**
* Silences this session's audio, nothing else: the capturer and the sink stay up, so a
* session sharing the display keeps hearing. A Punktfunk app is told, so its overlay can
* name the silence. Moonlight has no message for it.
*/
readonly "setSessionAudio": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetSessionAudioRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionAudio401", typeof SetSessionAudio401.Type> | PunktfunkError<"SetSessionAudio404", typeof SetSessionAudio404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetSessionAudioRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionAudio401", typeof SetSessionAudio401.Type> | PunktfunkError<"SetSessionAudio404", typeof SetSessionAudio404.Type>>;
  }
  /**
* Request a keyframe on one session
*/
readonly "requestSessionIdr": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RequestSessionIdr401", typeof RequestSessionIdr401.Type> | PunktfunkError<"RequestSessionIdr404", typeof RequestSessionIdr404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RequestSessionIdr401", typeof RequestSessionIdr401.Type> | PunktfunkError<"RequestSessionIdr404", typeof RequestSessionIdr404.Type>>;
  }
  /**
* One frame per pad state the host applies — what it injects, not what the client
* says it sent — so a controller question is answered from the host's own hand
* instead of an evdev dump. `data:` is a [`PadFrame`]; `event:` is `pad.state`.
* Attaching replays every live pad, so a button already held draws at once.
* 
* Console lane only: a paired certificate is not bound to a session id, and this
* is the operator's own machine watching its own input.
* 
* Nothing is published while nobody is attached, so a console on another page —
* or none at all — costs the input thread one atomic load per pad event.
*/
readonly "streamSessionPads": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StreamSessionPads401", typeof StreamSessionPads401.Type> | PunktfunkError<"StreamSessionPads404", typeof StreamSessionPads404.Type> | PunktfunkError<"StreamSessionPads503", typeof StreamSessionPads503.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StreamSessionPads401", typeof StreamSessionPads401.Type> | PunktfunkError<"StreamSessionPads404", typeof StreamSessionPads404.Type> | PunktfunkError<"StreamSessionPads503", typeof StreamSessionPads503.Type>>;
  }
  /**
* One frame per pad state the host applies — what it injects, not what the client
* says it sent — so a controller question is answered from the host's own hand
* instead of an evdev dump. `data:` is a [`PadFrame`]; `event:` is `pad.state`.
* Attaching replays every live pad, so a button already held draws at once.
* 
* Console lane only: a paired certificate is not bound to a session id, and this
* is the operator's own machine watching its own input.
* 
* Nothing is published while nobody is attached, so a console on another page —
* or none at all — costs the input thread one atomic load per pad event.
*/
readonly "streamSessionPadsSse": (id: string) => Stream.Stream<{ readonly event: string; readonly id: string | undefined; readonly data: typeof StreamSessionPads200Sse.Type }, HttpClientError.HttpClientError | SchemaError | Sse.Retry | Sse.SseError, typeof StreamSessionPads200Sse.DecodingServices>
  /**
* Which controller this session is: slot 0 is Player 1, and a local co-op game
* reads that order. Without a pick the slot is whichever comes free, so the pad
* that moves first takes Player 1 and the order changes on every reconnect.
* 
* The pick is a reservation, not a seizure. A pad already built keeps the slot it
* was created under until it re-plugs; a slot another live session asked for first
* stays theirs and this call answers `reserved: false`. It is remembered against
* the device's pairing, so the same device reconnects as the same player — an
* anonymous session's pick lasts only as long as the session.
* 
* With `share`, this session's pads join the slot's controller instead: buttons
* combine, each trigger and stick takes the stronger input, and every pad on it
* rumbles. With no one on the slot, the session takes it as a pick would. A share
* lasts this session only and leaves the remembered pick alone.
*/
readonly "setSessionPlayer": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetSessionPlayerRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetSessionPlayer200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionPlayer400", typeof SetSessionPlayer400.Type> | PunktfunkError<"SetSessionPlayer401", typeof SetSessionPlayer401.Type> | PunktfunkError<"SetSessionPlayer404", typeof SetSessionPlayer404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly payload: typeof SetSessionPlayerRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetSessionPlayer200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSessionPlayer400", typeof SetSessionPlayer400.Type> | PunktfunkError<"SetSessionPlayer401", typeof SetSessionPlayer401.Type> | PunktfunkError<"SetSessionPlayer404", typeof SetSessionPlayer404.Type>>;
  }
  readonly "statsCaptureLive": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StatsCaptureLiveParams.Encoded | undefined; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StatsCaptureLive200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureLive401", typeof StatsCaptureLive401.Type> | PunktfunkError<"StatsCaptureLive404", typeof StatsCaptureLive404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly params?: typeof StatsCaptureLiveParams.Encoded | undefined; readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StatsCaptureLive200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureLive401", typeof StatsCaptureLive401.Type> | PunktfunkError<"StatsCaptureLive404", typeof StatsCaptureLive404.Type>>;
  }
  /**
* Streaming loops emit aggregated samples every 1–2 s into the in-progress
* capture (`GET /stats/capture/live`).
*/
readonly "statsCaptureStart": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StatsCaptureStart200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureStart401", typeof StatsCaptureStart401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StatsCaptureStart200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureStart401", typeof StatsCaptureStart401.Type>>;
  }
  readonly "statsCaptureStatus": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StatsCaptureStatus200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureStatus401", typeof StatsCaptureStatus401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StatsCaptureStatus200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureStatus401", typeof StatsCaptureStatus401.Type>>;
  }
  /**
* Disarm and write the capture to disk atomically.
*/
readonly "statsCaptureStop": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StatsCaptureStop200.Type | void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureStop401", typeof StatsCaptureStop401.Type> | PunktfunkError<"StatsCaptureStop500", typeof StatsCaptureStop500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StatsCaptureStop200.Type | void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsCaptureStop401", typeof StatsCaptureStop401.Type> | PunktfunkError<"StatsCaptureStop500", typeof StatsCaptureStop500.Type>>;
  }
  /**
* Summaries only (`meta`, no sample body), newest first.
*/
readonly "statsRecordingsList": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StatsRecordingsList200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsRecordingsList401", typeof StatsRecordingsList401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StatsRecordingsList200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsRecordingsList401", typeof StatsRecordingsList401.Type>>;
  }
  readonly "statsRecordingGet": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof StatsRecordingGet200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsRecordingGet401", typeof StatsRecordingGet401.Type> | PunktfunkError<"StatsRecordingGet404", typeof StatsRecordingGet404.Type> | PunktfunkError<"StatsRecordingGet500", typeof StatsRecordingGet500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof StatsRecordingGet200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsRecordingGet401", typeof StatsRecordingGet401.Type> | PunktfunkError<"StatsRecordingGet404", typeof StatsRecordingGet404.Type> | PunktfunkError<"StatsRecordingGet500", typeof StatsRecordingGet500.Type>>;
  }
  readonly "statsRecordingDelete": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsRecordingDelete401", typeof StatsRecordingDelete401.Type> | PunktfunkError<"StatsRecordingDelete404", typeof StatsRecordingDelete404.Type> | PunktfunkError<"StatsRecordingDelete500", typeof StatsRecordingDelete500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"StatsRecordingDelete401", typeof StatsRecordingDelete401.Type> | PunktfunkError<"StatsRecordingDelete404", typeof StatsRecordingDelete404.Type> | PunktfunkError<"StatsRecordingDelete500", typeof StatsRecordingDelete500.Type>>;
  }
  /**
* Live host status
*/
readonly "getStatus": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetStatus200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetStatus401", typeof GetStatus401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetStatus200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetStatus401", typeof GetStatus401.Type>>;
  }
  /**
* The titles of the owner profile's library that a Steam entry of their own may start: games
* with a launch recipe, no launchers and no Steam titles. Each names its source, its platform
* as the library has it and the art kinds the host serves for it at `GET /library/art`. Admin
* lane only.
*/
readonly "listSteamEntries": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListSteamEntries200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListSteamEntries401", typeof ListSteamEntries401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListSteamEntries200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListSteamEntries401", typeof ListSteamEntries401.Type>>;
  }
  /**
* The plugin sends the whole map after each sync: version 1, each synced title's library id →
* the 32-bit app id of its entry, and `own`, every other entry it made. The library leaves out
* the `steam:<app id>` title of each, and a launch of a synced title in Game Mode asks Steam to
* run its entry. Admin lane only.
*/
readonly "setSteamEntries": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetSteamEntriesRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSteamEntries400", typeof SetSteamEntries400.Type> | PunktfunkError<"SetSteamEntries401", typeof SetSteamEntries401.Type> | PunktfunkError<"SetSteamEntries500", typeof SetSteamEntries500.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetSteamEntriesRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetSteamEntries400", typeof SetSteamEntries400.Type> | PunktfunkError<"SetSteamEntries401", typeof SetSteamEntries401.Type> | PunktfunkError<"SetSteamEntries500", typeof SetSteamEntries500.Type>>;
  }
  /**
* Merged view across sources, annotated with what this host has and can run. A source past its
* freshness window is refreshed first; a miss keeps the last copy marked `stale` — the pin
* travelled with the entry.
*/
readonly "getPluginCatalog": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPluginCatalog200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginCatalog401", typeof GetPluginCatalog401.Type> | PunktfunkError<"GetPluginCatalog403", typeof GetPluginCatalog403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPluginCatalog200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginCatalog401", typeof GetPluginCatalog401.Type> | PunktfunkError<"GetPluginCatalog403", typeof GetPluginCatalog403.Type>>;
  }
  /**
* `{source, id}` installs the catalog pin after re-checking integrity, or `{spec,
* accept_unverified: true}` installs unreviewed code the operator owns. `202` + job id; watch at
* `GET /store/jobs/{id}`. A seat host installs into the seat's own plugins, which its own runner
* runs as the seat's account. On a person's own account it installs for that person's own
* session, from the built-in source alone: what it installs runs as them. A Windows seat's
* person installs from the built-in source alone too.
* 
* Package operations queue and run in order, since `bun` shares a lockfile and `node_modules`;
* store installs waiting next to each other go in one `bun add`. The same request as the newest
* unfinished job on that package returns that job's id. `409` only while 64 jobs are unfinished.
*/
readonly "installPlugin": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof InstallPluginRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof InstallPlugin202.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallPlugin400", typeof InstallPlugin400.Type> | PunktfunkError<"InstallPlugin401", typeof InstallPlugin401.Type> | PunktfunkError<"InstallPlugin403", typeof InstallPlugin403.Type> | PunktfunkError<"InstallPlugin409", typeof InstallPlugin409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof InstallPluginRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof InstallPlugin202.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"InstallPlugin400", typeof InstallPlugin400.Type> | PunktfunkError<"InstallPlugin401", typeof InstallPlugin401.Type> | PunktfunkError<"InstallPlugin403", typeof InstallPlugin403.Type> | PunktfunkError<"InstallPlugin409", typeof InstallPlugin409.Type>>;
  }
  /**
* Plugins-dir packages, with provenance and live registration. No provenance record means CLI
* install (`tier: "cli"`); absence is the answer, not a gap.
*/
readonly "listInstalledPlugins": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListInstalledPlugins200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListInstalledPlugins401", typeof ListInstalledPlugins401.Type> | PunktfunkError<"ListInstalledPlugins403", typeof ListInstalledPlugins403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListInstalledPlugins200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListInstalledPlugins401", typeof ListInstalledPlugins401.Type> | PunktfunkError<"ListInstalledPlugins403", typeof ListInstalledPlugins403.Type>>;
  }
  /**
* List recent package jobs
*/
readonly "listPluginJobs": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListPluginJobs200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPluginJobs401", typeof ListPluginJobs401.Type> | PunktfunkError<"ListPluginJobs403", typeof ListPluginJobs403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListPluginJobs200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPluginJobs401", typeof ListPluginJobs401.Type> | PunktfunkError<"ListPluginJobs403", typeof ListPluginJobs403.Type>>;
  }
  /**
* Poll this while `state` is `running`; `phase` names the step and `log` carries the tail of the
* package manager's output. An install stays `running` in `starting` until its plugin registers.
*/
readonly "getPluginJob": {
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPluginJob200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginJob401", typeof GetPluginJob401.Type> | PunktfunkError<"GetPluginJob403", typeof GetPluginJob403.Type> | PunktfunkError<"GetPluginJob404", typeof GetPluginJob404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(id: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPluginJob200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginJob401", typeof GetPluginJob401.Type> | PunktfunkError<"GetPluginJob403", typeof GetPluginJob403.Type> | PunktfunkError<"GetPluginJob404", typeof GetPluginJob404.Type>>;
  }
  /**
* Bypasses the freshness window, re-fetches all sources, returns the merged catalog.
*/
readonly "refreshPluginCatalog": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof RefreshPluginCatalog200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RefreshPluginCatalog401", typeof RefreshPluginCatalog401.Type> | PunktfunkError<"RefreshPluginCatalog403", typeof RefreshPluginCatalog403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof RefreshPluginCatalog200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"RefreshPluginCatalog401", typeof RefreshPluginCatalog401.Type> | PunktfunkError<"RefreshPluginCatalog403", typeof RefreshPluginCatalog403.Type>>;
  }
  /**
* Plugins run only while the runner is on. The runner discovers units at startup, so a freshly
* installed plugin may not have appeared yet. On a seat host on a person's own account the
* runner is theirs: any lane but their own session reads it as not installed.
*/
readonly "getPluginRuntime": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetPluginRuntime200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginRuntime401", typeof GetPluginRuntime401.Type> | PunktfunkError<"GetPluginRuntime403", typeof GetPluginRuntime403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetPluginRuntime200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetPluginRuntime401", typeof GetPluginRuntime401.Type> | PunktfunkError<"GetPluginRuntime403", typeof GetPluginRuntime403.Type>>;
  }
  /**
* On a seat host on a person's own account only their own session switches it.
*/
readonly "setPluginRuntime": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetPluginRuntimeRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof SetPluginRuntime200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetPluginRuntime400", typeof SetPluginRuntime400.Type> | PunktfunkError<"SetPluginRuntime401", typeof SetPluginRuntime401.Type> | PunktfunkError<"SetPluginRuntime403", typeof SetPluginRuntime403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof SetPluginRuntimeRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof SetPluginRuntime200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"SetPluginRuntime400", typeof SetPluginRuntime400.Type> | PunktfunkError<"SetPluginRuntime401", typeof SetPluginRuntime401.Type> | PunktfunkError<"SetPluginRuntime403", typeof SetPluginRuntime403.Type>>;
  }
  /**
* List catalog sources
*/
readonly "listPluginSources": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ListPluginSources200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPluginSources401", typeof ListPluginSources401.Type> | PunktfunkError<"ListPluginSources403", typeof ListPluginSources403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ListPluginSources200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ListPluginSources401", typeof ListPluginSources401.Type> | PunktfunkError<"ListPluginSources403", typeof ListPluginSources403.Type>>;
  }
  /**
* Its entries become installable and attributed to it. They never carry `verified`; that badge is
* the built-in source alone.
*/
readonly "putPluginSource": {
    <Config extends OperationConfig | undefined = undefined>(name: string, options: { readonly payload: typeof PutPluginSourceRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PutPluginSource400", typeof PutPluginSource400.Type> | PunktfunkError<"PutPluginSource401", typeof PutPluginSource401.Type> | PunktfunkError<"PutPluginSource403", typeof PutPluginSource403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(name: string, options: { readonly payload: typeof PutPluginSourceRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"PutPluginSource400", typeof PutPluginSource400.Type> | PunktfunkError<"PutPluginSource401", typeof PutPluginSource401.Type> | PunktfunkError<"PutPluginSource403", typeof PutPluginSource403.Type>>;
  }
  /**
* Remove a catalog source
*/
readonly "deletePluginSource": {
    <Config extends OperationConfig | undefined = undefined>(name: string, options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<void, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeletePluginSource401", typeof DeletePluginSource401.Type> | PunktfunkError<"DeletePluginSource403", typeof DeletePluginSource403.Type>>;
    <Config extends OperationConfig | undefined = undefined>(name: string, options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<void, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"DeletePluginSource401", typeof DeletePluginSource401.Type> | PunktfunkError<"DeletePluginSource403", typeof DeletePluginSource403.Type>>;
  }
  /**
* Drops the package and its provenance, then restarts the runner. Only names the runner would
* supervise: a shared dependency cannot be ripped out of the tree. Queues as an install does.
*/
readonly "uninstallPlugin": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof UninstallPluginRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof UninstallPlugin202.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UninstallPlugin400", typeof UninstallPlugin400.Type> | PunktfunkError<"UninstallPlugin401", typeof UninstallPlugin401.Type> | PunktfunkError<"UninstallPlugin403", typeof UninstallPlugin403.Type> | PunktfunkError<"UninstallPlugin409", typeof UninstallPlugin409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof UninstallPluginRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof UninstallPlugin202.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"UninstallPlugin400", typeof UninstallPlugin400.Type> | PunktfunkError<"UninstallPlugin401", typeof UninstallPlugin401.Type> | PunktfunkError<"UninstallPlugin403", typeof UninstallPlugin403.Type> | PunktfunkError<"UninstallPlugin409", typeof UninstallPlugin409.Type>>;
  }
  /**
* Only for install kinds that support it. No version or URL in the body — the host
* installs the verified manifest. Poll `GET /update/status` (`job`); after restart,
* the outcome is `last_result`.
*/
readonly "applyUpdate": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ApplyUpdateRequestJson.Encoded; readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ApplyUpdate202.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ApplyUpdate401", typeof ApplyUpdate401.Type> | PunktfunkError<"ApplyUpdate409", typeof ApplyUpdate409.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly payload: typeof ApplyUpdateRequestJson.Encoded; readonly config?: Config | undefined }): Effect.Effect<WithOptionalResponse<typeof ApplyUpdate202.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ApplyUpdate401", typeof ApplyUpdate401.Type> | PunktfunkError<"ApplyUpdate409", typeof ApplyUpdate409.Type>>;
  }
  /**
* One forced check per 30 s. `last_error` is a failed check; `not_published`
* is an empty channel, not a failure.
*/
readonly "forceUpdateCheck": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof ForceUpdateCheck200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ForceUpdateCheck401", typeof ForceUpdateCheck401.Type> | PunktfunkError<"ForceUpdateCheck409", typeof ForceUpdateCheck409.Type> | PunktfunkError<"ForceUpdateCheck429", typeof ForceUpdateCheck429.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof ForceUpdateCheck200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"ForceUpdateCheck401", typeof ForceUpdateCheck401.Type> | PunktfunkError<"ForceUpdateCheck409", typeof ForceUpdateCheck409.Type> | PunktfunkError<"ForceUpdateCheck429", typeof ForceUpdateCheck429.Type>>;
  }
  /**
* A cache older than 6 h may kick a background refresh. The response never
* blocks on the network.
*/
readonly "getUpdateStatus": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetUpdateStatus200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetUpdateStatus401", typeof GetUpdateStatus401.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetUpdateStatus200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetUpdateStatus401", typeof GetUpdateStatus401.Type>>;
  }
  /**
* Where to reach the browser plane
*/
readonly "getWebTransport": {
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config: Config }): Effect.Effect<WithOptionalResponse<typeof GetWebTransport200.Type, Config>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetWebTransport404", typeof GetWebTransport404.Type>>;
    <Config extends OperationConfig | undefined = undefined>(options: { readonly config?: Config | undefined } | undefined): Effect.Effect<WithOptionalResponse<typeof GetWebTransport200.Type, Config | undefined>, HttpClientError.HttpClientError | SchemaError | PunktfunkError<"GetWebTransport404", typeof GetWebTransport404.Type>>;
  }
}

export interface PunktfunkError<Tag extends string, E> {
  readonly _tag: Tag
  readonly request: HttpClientRequest.HttpClientRequest
  readonly response: HttpClientResponse.HttpClientResponse
  readonly cause: E
}

class PunktfunkErrorImpl extends Data.Error<{
  _tag: string
  cause: any
  request: HttpClientRequest.HttpClientRequest
  response: HttpClientResponse.HttpClientResponse
}> {}

export const PunktfunkError = <Tag extends string, E>(
  tag: Tag,
  cause: E,
  response: HttpClientResponse.HttpClientResponse,
): PunktfunkError<Tag, E> =>
  new PunktfunkErrorImpl({
    _tag: tag,
    cause,
    response,
    request: response.request,
  }) as any
