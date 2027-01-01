#!/bin/sh
# Upload one package to a Gitea registry, replacing the same version:
#
#   TOKEN=… sh scripts/ci/publish-package.sh <version URL> <upload URL> <file>
#
# Jobs of one run upload to the same registry at once. Gitea rebuilds the index inside each
# upload, and two rebuilds at once answer one of them with a 500 after its package is stored.
# The registry refuses a version it holds with a 409, so every try deletes the version first;
# on the first try there is none and the 404 is fine.
#
# The user is the token's owner, not the push actor.
set -u
version_url=$1 upload_url=$2 file=$3
tries=5

echo "uploading $file"
i=1
while :; do
  curl -fsS -o /dev/null --user "enricobuehler:$TOKEN" -X DELETE "$version_url" || true
  curl -fsS --user "enricobuehler:$TOKEN" --upload-file "$file" "$upload_url" && exit 0
  [ "$i" -ge "$tries" ] && break
  echo "::warning::upload of $file failed, try $i of $tries" >&2
  sleep $((i * ${PUBLISH_WAIT_S:-10}))
  i=$((i + 1))
done
echo "::error::upload of $file failed $tries times" >&2
exit 1
