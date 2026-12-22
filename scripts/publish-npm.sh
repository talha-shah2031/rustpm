#!/bin/sh
set -eu

for package_dir in rustpm-linux-x64 rustpm-linux-arm64 rustpm; do
    dir="packages/$package_dir"
    name=$(node -p "require('./$dir/package.json').name")
    version=$(node -p "require('./$dir/package.json').version")

    if npm view "$name@$version" version >/dev/null 2>&1; then
        echo "$name@$version is already published; skipping"
        continue
    fi

    echo "Publishing $name@$version"
    (cd "$dir" && npm publish --access public --provenance)
done
