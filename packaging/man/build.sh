#!/bin/sh
# Regenerate apprise.1 and apprise.1.html from apprise.md with Ronn-NG, run
# in a container so no local Ruby is needed. Date local edits today and
# use the source commit date for reproducible builds after commit.
set -eu
cd "$(dirname "$0")"
if git diff --quiet HEAD -- apprise.md; then
  date=$(git log -1 --format=%cs -- apprise.md)
else
  date=$(date +%F)
fi
# Mustache 1.1.3 returns an array for template_path, breaking Ronn-NG HTML output.
docker run --rm -v "$PWD":/man -w /man ruby:4.0 sh -c "
  gem install --no-document -q mustache:1.1.2 ronn-ng:0.10.1 >/dev/null &&
  ronn --roff --html --date=$date --organization='Chris Caron <lead2gold@gmail.com>' apprise.md"
