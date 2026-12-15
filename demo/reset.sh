#!/bin/sh
# Starts the demo afresh: new containers, so new mail, calendars, contacts
# and Meron profile. Run daily from cron; also the way to start it.
set -eu
cd "$(dirname "$0")"

# The Meron commit the lab is pinned to, unless .env or the caller says.
MERON_REV=${MERON_REV:-$(cat ../meron.rev)}
export MERON_REV

docker compose down --volumes --remove-orphans
docker compose up --detach --build --wait
docker image prune --force --filter label=com.docker.compose.project=meron-demo >/dev/null
