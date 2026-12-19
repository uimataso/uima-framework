# uima-framework dev tasks
# usage: nix develop -c just <recipe>   (or: just <recipe> from inside the shell)

default:
    @just --list

# run the tests; nextest skips doctests, so they run separately
test: test-nix
    cargo nextest run --workspace --all-features --no-tests=pass
    cargo test --doc --workspace --all-features

# the flake checks named `test-*`, the tests nix runs
test-nix:
    #!/usr/bin/env bash
    set -euo pipefail
    checks=".#checks.$(nix eval --impure --raw --expr builtins.currentSystem)"
    names=$(nix eval --raw "$checks" --apply 'cs: toString (builtins.filter
      (n: builtins.match "test-.*" n != null) (builtins.attrNames cs))')
    if [[ -z $names ]]; then
        echo "no test-* checks in $checks" >&2
        exit 1
    fi
    tr ' ' '\n' <<< "$names" | sed "s|^|$checks.|" | xargs nix build --no-link

# format every file (rust, toml, markdown, nix, yaml; see treefmt.nix)
fmt:
    treefmt

# check formatting without modifying files
check-fmt:
    treefmt --fail-on-change

# lint (warnings are errors)
check-lint:
    cargo clippy --workspace --all-targets --all-features -- -D warnings

# the text and test file checks of the docs and testing rules, built by nix
check-text:
    #!/usr/bin/env bash
    set -euo pipefail
    checks=".#checks.$(nix eval --impure --raw --expr builtins.currentSystem)"
    nix build --no-link -L "$checks.text-chars" "$checks.testing-files"

# every check-* recipe, the static checks; `just check test` before a commit
check: check-fmt check-lint check-text

# write docs/rules/index.md from the rules; test-rule-index fails while it's out of date
rule-index:
    nix run .#rule-index -- --write

# mutation testing: break the code in small ways and check a test fails;
# slower than `test`, so it isn't part of `check` or CI
mutants *args:
    cargo mutants --workspace --test-tool nextest {{args}}

# the CI gate, which CI runs: the static checks and build in nix, then the tests
ci:
    nix flake check -L
    NEXTEST_PROFILE=ci nix develop -c just test
