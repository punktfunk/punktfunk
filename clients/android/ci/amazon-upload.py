#!/usr/bin/env python3
"""Upload the release APK to the Amazon Appstore and submit it for review.

The App Submission API takes APKs, not bundles, and only updates an app whose first version
went through the Developer Console. Stdlib only, like play-upload.py.

Usage:
  AMAZON_CLIENT_ID=... AMAZON_CLIENT_SECRET=... \
    python3 amazon-upload.py --app-id amzn1.devportal.mobileapp.... --apk app-release.apk \
      [--release-notes-file notes.txt]

Replace keeps the device targeting set in the console. An open edit is reused, so one opened by
hand in the console is submitted along with this APK. HTTP 412 means an earlier version is still
in Amazon review.
"""
import argparse, json, os, sys, time
import urllib.request, urllib.parse, urllib.error

TOKEN_URL = "https://api.amazon.com/auth/o2/token"
API = "https://developer.amazon.com/api/appstore/v1/applications"


class ApiError(Exception):
    def __init__(self, code, method, url, body):
        super().__init__(f"HTTP {code} from {method} {url}\n{body}")
        self.code = code


def call(method, url, token=None, data=None, headers=None):
    """Returns (parsed JSON body or None, ETag header). Retries 5xx and dropped connections."""
    headers = dict(headers or {})
    if token:
        headers["Authorization"] = f"Bearer {token}"
    last = None
    for attempt in range(4):
        if attempt:
            print(f"transient Amazon API failure ({last}); retry {attempt}/3 in {3**attempt}s")
            time.sleep(3**attempt)
        req = urllib.request.Request(url, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=600) as r:
                body = r.read()
                return (json.loads(body) if body else None), r.headers.get("ETag")
        except urllib.error.HTTPError as e:
            if e.code >= 500:
                last = f"HTTP {e.code}"
                continue
            raise ApiError(e.code, method, url, e.read().decode("utf-8", "replace"))
        except urllib.error.URLError as e:
            last = str(getattr(e, "reason", e))
    sys.exit(f"ERROR: {method} {url} still failing after retries: {last}")


def access_token():
    cid, secret = os.environ.get("AMAZON_CLIENT_ID"), os.environ.get("AMAZON_CLIENT_SECRET")
    if not cid or not secret:
        sys.exit("ERROR: AMAZON_CLIENT_ID and AMAZON_CLIENT_SECRET must be set")
    form = urllib.parse.urlencode({
        "grant_type": "client_credentials", "client_id": cid, "client_secret": secret,
        "scope": "appstore::apps:readwrite"}).encode()
    tok, _ = call("POST", TOKEN_URL, data=form,
                  headers={"Content-Type": "application/x-www-form-urlencoded"})
    return tok["access_token"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app-id", required=True)
    ap.add_argument("--apk", required=True)
    ap.add_argument("--release-notes-file", help="set as Recent changes in every listing language")
    a = ap.parse_args()

    with open(a.apk, "rb") as f:
        blob = f.read()
    notes = None
    if a.release_notes_file:
        with open(a.release_notes_file, encoding="utf-8") as f:
            notes = f.read().strip()
        if not notes:
            sys.exit(f"ERROR: release-notes file is empty: {a.release_notes_file}")

    tok = access_token()
    app = f"{API}/{a.app_id}"
    try:
        open_edit, _ = call("GET", f"{app}/edits", tok)
        if open_edit and open_edit.get("id"):
            edit = open_edit["id"]
            print(f"reusing open edit {edit}")
        else:
            edit = call("POST", f"{app}/edits", tok, b"")[0]["id"]
            print(f"created edit {edit}")
        e = f"{app}/edits/{edit}"

        apks, _ = call("GET", f"{e}/apks", tok)
        apk_type = {"Content-Type": "application/vnd.android.package-archive"}
        print(f"uploading {a.apk} ({len(blob)} bytes) ...")
        if not apks:
            res, _ = call("POST", f"{e}/apks/upload", tok, blob, apk_type)
        elif len(apks) == 1:
            _, etag = call("GET", f"{e}/apks/{apks[0]['id']}", tok)
            res, _ = call("PUT", f"{e}/apks/{apks[0]['id']}/replace", tok, blob,
                          {**apk_type, "If-Match": etag})
        else:
            sys.exit(f"ERROR: the edit holds {len(apks)} APKs; this script replaces exactly one")
        print(f"uploaded versionCode={res.get('versionCode')}")

        if notes:
            listings, _ = call("GET", f"{e}/listings", tok)
            for lang in (listings or {}).get("listings", {}):
                listing, etag = call("GET", f"{e}/listings/{lang}", tok)
                listing["recentChanges"] = notes
                call("PUT", f"{e}/listings/{lang}", tok, json.dumps(listing).encode(),
                     {"Content-Type": "application/json", "If-Match": etag})
                print(f"recent changes set for {lang}")

        _, etag = call("GET", e, tok)
        call("POST", f"{e}/commit", tok, b"", {"If-Match": etag})
        print(f"SUBMITTED: edit {edit} is in Amazon review")
    except ApiError as err:
        if err.code == 412:
            print("An earlier version is still in Amazon review; submit this one from the "
                  "Developer Console once that review clears.", file=sys.stderr)
        print(f"\nAMAZON API ERROR:\n{err}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
