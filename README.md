# uima-framework

The common base for my services: shared crates, one set of rules, and the nix and CI setup they all
build with.

- Rules for code and project setup: [docs/rules/](docs/rules/README.md)
- Architecture of the crates: [docs/architecture.md](docs/architecture.md)
- Standards the framework follows, and background reading: [docs/references.md](docs/references.md)
- Agent and contributor rules: [AGENTS.md](AGENTS.md)

## Development

Enter the dev shell with `nix develop` (or `direnv allow`), then run the
[recipes](docs/rules/project.md#recipes).
