#!/bin/sh
set -eu

case "${1:-npm}" in
    npm)
        registry=https://registry.npmjs.org
        set -- --access public --provenance
        ;;
    github)
        registry=https://npm.pkg.github.com
        set --
        ;;
    *)
        echo "usage: sh scripts/publish-npm.sh [npm|github]" >&2
        exit 2
        ;;
esac

for package_dir in rustpm-linux-x64 rustpm-linux-arm64 rustpm; do
    dir="packages/$package_dir"
    name=$(node -p "require('./$dir/package.json').name")
    version=$(node -p "require('./$dir/package.json').version")

    if npm view "$name@$version" version --registry "$registry" >/dev/null 2>&1; then
        echo "$name@$version is already published; skipping"
        continue
    fi

    echo "Publishing $name@$version"
    (cd "$dir" && npm publish --registry "$registry" "$@")
done
