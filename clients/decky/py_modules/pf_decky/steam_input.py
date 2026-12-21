"""The Steam Input layouts the plugin points its shortcuts at.

The touchscreen reaches the app as ``wl_touch`` only while a layout with "Touchscreen Native
Support" (``controller_action ts_n``) is active for the game. The plugin ships one
(``controller_config/punktfunk.vdf``, built on Steam's gamepad-fps template), copies it into
``controller_base/templates/`` so it is also a selectable template, and points each account's
configset entry for the shortcut's name at it. Steam keys a non-Steam game by its LOWERCASE
name, so the shortcuts named "Punktfunk" share one entry.

The client forwards a Steam Controller raw, so every key or mouse binding of its Deck-side
layout doubles on the host. Both Steam Controllers get a gamepad-only layout too. The client
reads no touchpad from a handheld's built-in controls, so a handheld's copy moves the mouse with
the right trackpad.
"""

import os
import re
import shutil
from pathlib import Path

import decky

CONTROLLER_TEMPLATE = "punktfunk.vdf"
TRITON_TEMPLATE = "punktfunk_triton.vdf"

# What Steam shows under the layout's name for a controller that is not a Deck.
OTHER_DESCRIPTION = "Native touchscreen and gamepad for Punktfunk streaming."

# Steam's handheld types besides the Deck, from its own controller type table.
HANDHELDS = (
    "controller_steamos_handheld",
    "controller_legion_go",
    "controller_legion_go_s",
    "controller_rog_ally",
    "controller_zotac_zone",
)

# Steam's controller type → the template its configset entry names. The Steam Controller 2
# (triton) has the Deck's inputs, so it takes our layout retyped; the 2015 one (gordon) takes
# Steam's own "Gamepad with Joystick Camera". Each handheld takes its own trackpad-mouse copy.
LAYOUTS = {
    "controller_neptune": CONTROLLER_TEMPLATE,
    "controller_triton": TRITON_TEMPLATE,
    "controller_steamcontroller_gordon": "gamepad_joystick.vdf",
    **{t: f"punktfunk_{t.removeprefix('controller_')}.vdf" for t in HANDHELDS},
}


def _steam_root() -> Path:
    """Steam's base dir on SteamOS (~/.steam/steam symlinks here)."""
    return Path(decky.DECKY_USER_HOME) / ".local" / "share" / "Steam"


def _controller_template_src() -> Path:
    return Path(decky.DECKY_PLUGIN_DIR) / "controller_config" / CONTROLLER_TEMPLATE


def _chown_like_parent(path: Path) -> None:
    """Give ``path`` its parent dir's owner, so Steam keeps write access. A no-op while the backend
    runs as the Deck's user; it matters if ``plugin.json`` gains the ``root`` flag. Best-effort."""
    try:
        st = path.parent.stat()
        os.chown(path, st.st_uid, st.st_gid)
    except OSError:
        pass


def _typed(text: str, ctype: str) -> str:
    """Our layout for another controller type. Its description names no Deck, and does not send
    the reader to the host's Steam: a handheld's own layout decides what its touchpad does."""
    text = re.sub(r'("description"\t\t)"[^"]+"', rf'\1"{OTHER_DESCRIPTION}"', text)
    return text.replace('"controller_neptune"', f'"{ctype}"')


def handheld_layout(text: str, ctype: str) -> str:
    """Our layout typed ``ctype``, its active right-trackpad group turned into Steam's
    trackpad mouse: motion moves the pointer, a click is a left click."""
    gid = re.search(r'"(\d+)"\t\t"right_trackpad active"', text).group(1)
    start = text.index(f'"id"\t\t"{gid}"')
    end = text.index("\n\t}\n", start)
    group = re.sub(r'"mode"\t\t"\w+"', '"mode"\t\t"absolute_mouse"', text[start:end], count=1)
    group = re.sub(r'"binding"\t\t"[^"]*"', '"binding"\t\t"mouse_button LEFT"', group)
    return _typed(text[:start] + group + text[end:], ctype)


def _configset_dirs() -> list[Path]:
    """Every Steam account's controller-config dir: one ``configset_<type>.vdf`` per type."""
    base = _steam_root() / "steamapps" / "common" / "Steam Controller Configs"
    return [p / "config" for p in sorted(base.glob("*")) if (p / "config").is_dir()]


def _vdf_tokens(text: str):
    """Yield ``(start, end, token)`` for each VDF token: ``{``, ``}``, or a quoted string with
    its quotes. A brace inside quotes is text, and a backslash escapes the next character, as
    Steam writes them."""
    i, n = 0, len(text)
    while i < n:
        if text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            yield i, j + 1, text[i : j + 1]
            i = j + 1
        else:
            if text[i] in "{}":
                yield i, i + 1, text[i]
            i += 1


def _upsert_configset_entry(text: str, key: str, source_type: str, source_val: str) -> str:
    """Set the top-level ``"<key>" { "<source_type>" "<source_val>" }`` block in a
    ``configset_<type>.vdf``: replace the block of the depth-1 key (case-insensitive), or insert
    one before the last top-level closing brace. The key is written escaped and braces count
    only outside quotes, so every other game's entry stays byte-for-byte intact. An empty file
    gets the ``"controller_config" { }`` skeleton."""
    quoted = '"' + key.replace("\\", "\\\\").replace('"', '\\"') + '"'
    block = f'\t{quoted}\n\t{{\n\t\t"{source_type}"\t\t"{source_val}"\n\t}}\n'
    if '"controller_config"' not in text:
        return '"controller_config"\n{\n' + block + "}\n"

    want = quoted.lower()
    depth, prev, found, last_close = 0, None, None, -1
    for start, end, tok in _vdf_tokens(text):
        if tok == "{":
            depth += 1
            # A string followed by "{" one level into controller_config is a game's key.
            if depth == 2 and prev is not None and prev[1].lower() == want:
                found = prev[0]
        elif tok == "}":
            depth -= 1
            if depth == 1 and found is not None:
                line_start = text.rfind("\n", 0, found) + 1
                cut = line_start if not text[line_start:found].strip() else found
                # Take the block's own newline too, so rewrites don't pile up blank lines.
                if text[end : end + 1] == "\n":
                    end += 1
                return text[:cut] + block + text[end:]
            if depth == 0:
                last_close = start
        prev = (start, tok)

    if last_close == -1:
        return text.rstrip() + "\n" + block
    return text[:last_close] + block + text[last_close:]


def _point_configset(f: Path, key: str, template: str) -> None:
    """Point ``key`` at ``template`` in configset ``f``, keeping one backup of the original."""
    text = f.read_text(encoding="utf-8") if f.exists() else ""
    new = _upsert_configset_entry(text, key, "template", template)
    if new == text:
        return
    if f.exists():
        bak = f.with_name(f.name + ".pf-bak")
        if not bak.exists():
            shutil.copyfile(f, bak)
            _chown_like_parent(bak)
    existed = f.exists()
    f.write_text(new, encoding="utf-8")
    if not existed:  # a new file takes its parent's owner, as Steam's own do
        _chown_like_parent(f)


def _template_dir() -> Path:
    return _steam_root() / "controller_base" / "templates"


def _write_templates(tdir: Path) -> None:
    """Write the Deck's layout and each typed copy of it as selectable Steam templates."""
    text = _controller_template_src().read_text(encoding="utf-8")
    bodies = {
        CONTROLLER_TEMPLATE: text,
        TRITON_TEMPLATE: _typed(text, "controller_triton"),
    }
    bodies.update({LAYOUTS[t]: handheld_layout(text, t) for t in HANDHELDS})
    for file, body in bodies.items():
        dst = tdir / file
        dst.write_text(body, encoding="utf-8")
        _chown_like_parent(dst)


def refresh_templates() -> None:
    """Bring templates an older plugin installed up to this one's. The configset entries stay as
    they are, so a layout the user picked for a shortcut is kept. Before the first launch there
    is no template, and nothing is written."""
    tdir = _template_dir()
    if not (tdir / CONTROLLER_TEMPLATE).exists():
        return
    try:
        _write_templates(tdir)
    except OSError as e:
        decky.logger.warning("controller templates not refreshed: %s", e)


async def apply_controller_config(name: str) -> dict:
    """Install the layouts and point every account's configset entry for ``name`` at them, one
    per type in ``LAYOUTS``: ``{ok, applied, errors, accounts}``, or ``template-missing``.
    Best-effort and idempotent: a controller tweak never blocks a launch, so failures are
    reported, not raised."""
    src = _controller_template_src()
    if not src.exists():
        return {"ok": False, "error": "template-missing", "detail": str(src)}
    key = name.strip().lower()
    applied: list[str] = []
    errors: list[str] = []
    # 1) Ship ours as selectable templates (also the fallback if Steam clobbers the configset
    #    write on exit).
    try:
        tdir = _template_dir()
        tdir.mkdir(parents=True, exist_ok=True)
        _write_templates(tdir)
        applied.append("template")
    except OSError as e:
        errors.append(f"template: {e}")
    # 2) Point each Steam account's configsets at them for our game key.
    dirs = _configset_dirs()
    for d in dirs:
        try:
            for ctype, template in LAYOUTS.items():
                _point_configset(d / f"configset_{ctype}.vdf", key, template)
            applied.append(f"configset:{d.parent.name}")
        except OSError as e:
            errors.append(f"{d.parent.name}: {e}")
    decky.logger.info(
        "apply_controller_config key=%s applied=%s errors=%s", key, applied, errors
    )
    return {"ok": not errors, "applied": applied, "errors": errors, "accounts": len(dirs)}
