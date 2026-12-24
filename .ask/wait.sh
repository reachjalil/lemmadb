#!/bin/bash
# wait.sh N   Waits for a commit on this branch that wasn't asked about yet, and runs .ask/run.sh of it. The answer goes to target/goals-N.
n=$1
mkdir -p target
for ((i = 0; i < 180; i++)); do
  if git fetch --quiet --depth 1 origin "$BRANCH" && [[ $(git rev-parse FETCH_HEAD) != $(cat target/last 2>/dev/null) ]]; then
    git rev-parse FETCH_HEAD > target/last
    git checkout --quiet --force FETCH_HEAD
    mkdir -p "target/goals-$n"
    git log -1 --format=%B > "target/goals-$n/asked"
    SECONDS=0
    bash .ask/run.sh "target/goals-$n" > "target/goals-$n/said" 2>&1 || echo "status $?" >> "target/goals-$n/said"
    echo "$SECONDS seconds" >> "target/goals-$n/said"
    cat "target/goals-$n/said"
    exit 0
  fi
  sleep 5
done
echo "OVER=1" >> "$GITHUB_ENV"
