# Every formatter for the repo; see docs/rules/project.md#formatting.
# Programs are in alphabetical order.
{ ... }:
{
  projectRootFile = "flake.nix";
  # A fixture that must stay unsorted; see nix/tests.nix.
  settings.global.excludes = [ "nix/tests/unsorted/*" ];

  programs.cargo-sort.enable = true;

  programs.nixfmt.enable = true;

  programs.prettier = {
    enable = true;
    includes = [ "*.md" ];
    settings = {
      proseWrap = "always";
      printWidth = 100;
    };
  };

  # Reflows the Markdown of doc comments to 80 columns after the `///` and its indent, as rustfmt
  # leaves comments alone. Only MD013, reading no config file and keeping no cache of its own.
  programs.rumdl-format = {
    enable = true;
    includes = [ "*.rs" ];
  };
  settings.formatter.rumdl-format.options = [
    "--no-config"
    "--no-cache"
    "--config"
    "global.enable = [\"MD013\"]"
    "--config"
    "MD013.line-length = 80"
    "--config"
    "MD013.reflow = true"
    "--config"
    "MD013.reflow-mode = \"normalize\""
    "--config"
    "MD013.code-blocks = false"
    "--config"
    "MD013.tables = false"
  ];

  programs.rustfmt = {
    enable = true;
    edition = "2024";
  };

  programs.taplo.enable = true;

  programs.yamlfmt = {
    enable = true;
    settings.formatter.retain_line_breaks = true;
  };
}
