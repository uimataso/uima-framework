# The ways crates break U-FW-ROLE, U-FW-LIGHT, U-FW-PORT-SPLIT and U-FW-TESTING
# (docs/architecture.md), one message each.
# `workspaceDeps` is the workspace Cargo.toml's `[workspace.dependencies]`,
# and `crates` the crates' parsed Cargo.tomls.
{ lib }:
workspaceDeps: crates:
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

  # Outside technologies, which an inside crate must not depend on.
  outside = [
    "axum"
    "reqwest"
    "sqlx"
    "testcontainers"
    "utoipa"
  ];

  # Outside technologies that also make a crate heavy, as U-FW-LIGHT says.
  heavy = [
    "sqlx"
    "testcontainers"
    "utoipa"
  ];

  # A crate's role, or null when it names none there is.
  roleOf =
    crate:
    let
      role = crate.package.metadata.uima.role or null;
    in
    if lib.elem role (lib.attrNames mayDependOn) then role else null;
  roles = lib.listToAttrs (map (crate: lib.nameValuePair crate.package.name (roleOf crate)) crates);

  # Whether a crate says it is heavy, as U-FW-LIGHT asks of one whose purpose is.
  isHeavy = crate: crate.package.metadata.uima.heavy or false;
  heavyCrates = map (crate: crate.package.name) (lib.filter isHeavy crates);

  # The packages a crate depends on, for every target, also one renamed in
  # the crate's or the workspace's Cargo.toml. Dev-dependencies are left out,
  # since no app builds them.
  depsOf =
    crate:
    lib.unique (
      lib.concatMap (
        table:
        lib.mapAttrsToList (
          name: dep:
          if dep.workspace or false then workspaceDeps.${name}.package or name else dep.package or name
        ) ((table.dependencies or { }) // (table.build-dependencies or { }))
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
      heavyLibs = lib.intersectLists heavy deps;
      heavyCrateDeps = lib.intersectLists heavyCrates localDeps;
    in
    if role == null then
      [
        "U-FW-ROLE: ${name}: package.metadata.uima.role must be one of ${lib.concatStringsSep ", " (lib.attrNames mayDependOn)}"
      ]
    else
      # A dependency without a role is reported as its own violation.
      map (dep: "U-FW-ROLE: ${name}: ${role} must not depend on ${dep}, which is ${roles.${dep}}") (
        lib.filter (dep: roles.${dep} != null && !(lib.elem roles.${dep} mayDependOn.${role})) localDeps
      )
      ++ lib.optionals (role == "inside") (
        map (
          dep:
          "${
            if lib.elem dep heavy then "U-FW-ROLE, U-FW-LIGHT" else "U-FW-ROLE"
          }: ${name}: inside must not depend on ${dep}, an outside technology"
        ) (lib.intersectLists outside deps)
      )
      ++ lib.optional (
        role == "impl" && lib.length clients != 1
      ) "U-FW-PORT-SPLIT: ${name}: impl must depend on one client, not ${toString (lib.length clients)}"
      # Only the ones U-FW-ROLE allows, as it reports the rest.
      ++ lib.optionals (name == "uima-testing") (
        map (dep: "U-FW-TESTING: ${name}: must not depend on ${dep}, a crate of this repo") (
          lib.filter (dep: roles.${dep} != null && lib.elem roles.${dep} mayDependOn.${role}) localDeps
        )
      )
      ++ (
        if isHeavy crate then
          lib.optional (
            heavyLibs ++ heavyCrateDeps == [ ]
          ) "U-FW-LIGHT: ${name}: heavy, but depends on nothing heavy"
        else
          # An inside crate's heavy libraries are reported above, as outside ones.
          map (dep: "U-FW-LIGHT: ${name}: a light crate must not depend on ${dep}, which is heavy") (
            lib.optionals (role != "inside") heavyLibs ++ heavyCrateDeps
          )
      );
in
lib.concatMap violationsOf crates
