# The ways crates break U-FW-CRATE-DIR (docs/architecture.md), one message
# each. `crates` is each crate's directory, from the repo's root, and its
# parsed Cargo.toml.
{ lib }:
crates:
let
  violationsOf =
    { dir, toml }:
    let
      parts = lib.splitString "/" dir;
      group = lib.elemAt parts 1;
      name = lib.elemAt parts 2;
      expected =
        if group == "base" then
          "uima-${name}"
        else if name == group then
          "uima-${group}"
        else
          "uima-${group}-${name}";
      actual = toml.package.name or "none";
    in
    if lib.length parts != 3 || lib.head parts != "crates" then
      [ "U-FW-CRATE-DIR: ${dir}: a crate must be at crates/<group>/<dir>" ]
    else
      lib.optional (
        actual != expected
      ) "U-FW-CRATE-DIR: ${dir}: package must be ${expected}, not ${actual}";
in
lib.concatMap violationsOf crates
