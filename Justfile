set shell := ["bash", "-c"]

build:
    cargo check --locked --workspace
    cargo test --locked -p omega-core --lib
    cargo test --locked -p omega-slint
    cargo build --locked -p omega-slint

run:
    cargo run --locked -p omega-slint

package:
    bash scripts/build-native.sh

migration:
    node scripts/migrations.mjs

migration-status:
    node scripts/migrations.mjs status

migration-new name:
    node scripts/migrations.mjs new {{name}}

migration-import:
    node scripts/migrations.mjs import

version PART='patch':
    ver := `node scripts/bump-version.mjs {{PART}}`
    git add -- crates/omega-slint/Cargo.toml Cargo.lock
    git commit -m "chore: bump version to {{ver}}"

release PART='patch':
    @just version {{PART}}
    git push origin HEAD
    git tag "v$(node scripts/bump-version.mjs --current)"
    git push origin "v$(node scripts/bump-version.mjs --current)"
