#!/usr/bin/env bash

set -eu -o pipefail

# `main` is checked out with the file `a` modified in the worktree, and `b` replaces `a` with the directory `a/b`.
git init -b main
printf 'one\n' >a
printf 'keep\n' >keep
git add a keep
git commit -m A

git switch -c b
git rm -q a
mkdir a
printf 'dir\n' >a/b
git add a/b
git commit -m B

git switch main
printf 'two\n' >a
