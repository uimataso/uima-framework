# The ways crates break the roles docs/crates.md gives them, one message each.
# `crates` is the crates' parsed Cargo.tomls.
{ lib }:
crates:
let
  # The roles a crate of each role may depend on.
  mayDependOn = {
    inside = [
      "inside"
      "helper"
    ];
    client = [
      "inside"
      "wiring"
      "helper"
    ];
    impl = [
      "inside"
      "client"
      "helper"
    ];
    wiring = [
      "inside"
      "client"
      "wiring"
      "helper"
    ];
    helper = [ "helper" ];
  };

  # What an inside crate must not pull in.
  heavy = [
    "sqlx"
    "testcontainers"
    "utoipa"
  ];

  roleOf = crate: crate.package.metadata.uima.role or null;
  roles = lib.listToAttrs (map (crate: lib.nameValuePair crate.package.name (roleOf crate)) crates);

  # The packages a crate depends on, for every target. Dev-dependencies are
  # left out, since no app builds them.
  depsOf =
    crate:
    lib.unique (
      lib.concatMap (
        table:
        lib.mapAttrsToList (name: dep: dep.package or name) (
          (table.dependencies or { }) // (table.build-dependencies or { })
        )
      ) ([ crate ] ++ lib.attrValues (crate.target or { }))
    );

  violationsOf =
    crate:
    let
      inherit (crate.package) name;
      role = roleOf crate;
      deps = depsOf crate;
      localDeps = lib.filter (dep: roles ? ${dep}) deps;
      clients = lib.filter (dep: roles.${dep} == "client") localDeps;
    in
    if !(mayDependOn ? ${toString role}) then
      [
        "${name}: package.metadata.uima.role must be one of ${lib.concatStringsSep ", " (lib.attrNames mayDependOn)}"
      ]
    else
      # A dependency without a role is reported as its own violation.
      map (dep: "${name}: ${role} must not depend on ${dep}, which is ${roles.${dep}}") (
        lib.filter (dep: roles.${dep} != null && !(lib.elem roles.${dep} mayDependOn.${role})) localDeps
      )
      ++ lib.optionals (role == "inside") (
        map (dep: "${name}: inside must not depend on ${dep}, which is heavy") (
          lib.intersectLists heavy deps
        )
      )
      ++ lib.optional (
        role == "impl" && lib.length clients != 1
      ) "${name}: impl must depend on one client, not ${toString (lib.length clients)}";
in
lib.concatMap violationsOf crates
