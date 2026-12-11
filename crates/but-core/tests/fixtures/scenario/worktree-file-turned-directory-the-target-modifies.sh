#!/usr/bin/env bash

set -eu -o pipefail

# `main` is checked out with the file `a` replaced by the directory `a/b` in the worktree, and `b` modifies `a`.
git init -b main
printf 'one\n' >a
printf 'keep\n' >keep
git add a keep
git commit -m A

git switch -c b
printf 'two\n' >a
git commit -q -am B

git switch main
rm a
mkdir a
printf 'dir\n' >a/b
