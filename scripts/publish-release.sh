#!/bin/sh
# Package the Linux deb and publish the GitHub Release (and optionally an OCI
# artifact to GitHub Packages).
#
#   ./scripts/publish-release.sh
#   PUSH_OCI=1 ./scripts/publish-release.sh
#   VERSION=1.0.0 PUSH_OCI=1 ./scripts/publish-release.sh
#
# The release tag is `v<version>`. The tag/release is created on the remote
# `main` branch, so merge the version bump first. An existing release gets the
# assets replaced (`--clobber`) instead of a second release.
#
# GitHub Packages has no Debian registry. The .deb is the release asset; with
# PUSH_OCI=1 the same file is also published as a GHCR OCI artifact named
# ghcr.io/<owner>/<repo>:<tag> (an artifact, not a containerised installer).
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_dir=$(dirname -- "$script_dir")
cd "$repo_dir" || exit 1

need() {
  command -v "$1" >/dev/null 2>&1 || {
    printf 'publish-release.sh: %s is required\n' "$1" >&2
    exit 1
  }
}
need node
need gh
need git

VERSION=${VERSION:-$(node -p 'require("./package.json").version')}
TAG="v$VERSION"
DEB="dist/release/deepseek-harness_${VERSION}_$(dpkg --print-architecture).deb"

if [ "${ALLOW_DIRTY:-0}" != 1 ] && [ -n "$(git status --porcelain)" ]; then
  printf 'publish-release.sh: the working tree is dirty; commit the release first or set ALLOW_DIRTY=1\n' >&2
  exit 1
fi

if [ "${SKIP_PACKAGE:-0}" != 1 ]; then
  ./scripts/package-linux.sh
fi
test -f "$DEB" || {
  printf 'publish-release.sh: %s is missing\n' "$DEB" >&2
  exit 1
}
test -f "$DEB.sha256" || sha256sum "$DEB" > "$DEB.sha256"

notes="docs/releases/$TAG.md"
if [ -f "$notes" ]; then
  note_args="--notes-file $notes"
else
  note_args="--notes DeepSeek Harness $VERSION"
fi

if gh release view "$TAG" >/dev/null 2>&1; then
  gh release upload "$TAG" "$DEB" "$DEB.sha256" --clobber
else
  # shellcheck disable=SC2086 # note_args is an option pair.
  gh release create "$TAG" "$DEB" "$DEB.sha256" \
    --target main \
    --title "DeepSeek Harness $TAG" \
    --latest \
    $note_args
fi

if [ "${PUSH_OCI:-0}" = 1 ]; then
  need docker
  repo=$(gh repo view --json nameWithOwner -q .nameWithOwner)
  image=${GHCR_IMAGE:-ghcr.io/$(printf '%s' "$repo" | tr '[:upper:]' '[:lower:]')}
  user=$(gh api user -q .login)
  gh auth token | docker login ghcr.io -u "$user" --password-stdin
  context=$(mktemp -d)
  trap 'rm -rf "$context"' EXIT
  cp "$DEB" "$context/"
  cat > "$context/Dockerfile" <<DOCKER
FROM scratch
COPY $(basename "$DEB") /$(basename "$DEB")
LABEL org.opencontainers.image.source="https://github.com/$repo"
LABEL org.opencontainers.image.title="DeepSeek Harness Linux deb"
LABEL org.opencontainers.image.version="$VERSION"
LABEL org.opencontainers.image.description="OCI artifact containing $DEB"
DOCKER
  docker build -t "$image:$TAG" -t "$image:latest" "$context"
  docker push "$image:$TAG"
  docker push "$image:latest"
  printf 'publish-release.sh: OCI artifact %s:%s\n' "$image" "$TAG"
fi

printf 'publish-release.sh: release https://github.com/%s/releases/tag/%s\n' \
  "$(gh repo view --json nameWithOwner -q .nameWithOwner)" "$TAG"
