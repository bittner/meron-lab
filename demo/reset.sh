#!/bin/sh
# Starts the demo afresh: new containers, so new mail, calendars, contacts
# and Meron profile. Run daily from cron; also the way to start it.
set -eu
cd "$(dirname "$0")"

if [ "${DEMO_NO_BUILD:-0}" = "1" ]; then
	docker compose down --volumes --remove-orphans
	docker compose up --detach --no-build --wait
else
	# The Meron commit the lab is pinned to, unless MERON_REV is set in the environment.
	MERON_REV=${MERON_REV:-$(cat ../meron.rev)}
	export MERON_REV
	docker compose build
	docker compose down --volumes --remove-orphans
	docker compose up --detach --no-build --wait
	docker image prune --force --filter label=com.docker.compose.project=meron-demo >/dev/null
fi
