# Tests for the flake functions, on a fixture service. The framework's flake
# runs them as checks on Linux, where the images build.
{ pkgs, uimaLib }:
let
  inherit (pkgs) lib;

  rev = "0123456789abcdef0123456789abcdef01234567";
  sha = "0123456789ab";

  serviceWith =
    args:
    uimaLib.mkRustService (
      {
        self = {
          inherit rev;
          outPath = ./tests/fixture;
        };
        inherit (pkgs.stdenv.hostPlatform) system;
        name = "fixture";
        root = ./tests/fixture;
        extraSrc = [ ./tests/fixture/asset.txt ];
        mainProgram = "fixture";
        images.fixture = {
          ports = [ 8080 ];
          env.FOO = "bar";
          contents = pkgs: [ pkgs.hello ];
        };
        # The trailing slash is dropped.
        registry = "registry.test/owner/";
        source = "https://example.test/fixture";
      }
      // args
    );
  service = serviceWith { };

  # A project whose flake.lock pins the framework, with workflows that use
  # its actions.
  actionsProject =
    fixture:
    uimaLib.mkRustProject {
      self.outPath = ./tests/actions-${fixture};
      inherit (pkgs.stdenv.hostPlatform) system;
      name = "actions";
      root = ./tests/actions-${fixture};
    };

  # The role violations of crates given as
  # `{ <name> = { role, heavy, <Cargo.toml> }; }`, in a workspace with the
  # `[workspace.dependencies]` `workspaceDeps`.
  findRoleViolationsIn =
    workspaceDeps: crates:
    import ./crate-roles.nix { inherit lib; } workspaceDeps (
      lib.mapAttrsToList (
        name: crate:
        removeAttrs crate [
          "role"
          "heavy"
        ]
        // {
          package = {
            inherit name;
            metadata.uima =
              lib.optionalAttrs (crate ? role) { inherit (crate) role; }
              // lib.optionalAttrs (crate ? heavy) { inherit (crate) heavy; };
          };
        }
      ) crates
    );
  findRoleViolations = findRoleViolationsIn { };
  # The U-FW-CRATE-DIR violations of crates given as `{ <dir> = <package name>; }`.
  findDirViolations =
    crates:
    import ./crate-dirs.nix { inherit lib; } (
      lib.mapAttrsToList (dir: name: {
        inherit dir;
        toml.package = lib.optionalAttrs (name != null) { inherit name; };
      }) crates
    );

  # `rule-checks <check>`, run where `setup` writes its fixture, prints
  # `expected`, and fails when it prints anything. `put <path> <text>` writes
  # a file, with the text's `\x` escapes as bytes, so this file stays ASCII.
  ruleCheckPrints =
    name: check: setup: expected:
    pkgs.runCommand name { } ''
      put() {
        mkdir -p "$(dirname "$1")"
        printf '%b' "$2" > "$1"
      }
      mkdir fixture
      cd fixture
      ${setup}
      status=0
      ${lib.getExe (pkgs.callPackage ./rule-checks.nix { })} ${check} > ../out || status=$?
      printf '%s' ${lib.escapeShellArg expected} > ../expected
      diff ../expected ../out
      [[ $status == ${if expected == "" then "0" else "1"} ]]
      touch $out
    '';

  # One crate of each role.
  oneOfEach = lib.genAttrs [ "inside" "client" "impl" "wiring" "helper" ] (
    role: { inherit role; } // lib.optionalAttrs (role == "impl") { dependencies.client = { }; }
  );

  # The parts evaluate as the docs say.
  failures = lib.runTests {
    testEachSystem = {
      expr =
        lib.attrNames
          (uimaLib.eachSystem (system: {
            x = system;
          })).x;
      expected = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
    };
    testPackages = {
      expr = lib.attrNames service.packages;
      expected = [
        "fixture"
        "fixture-image"
      ];
    };
    testChecks = {
      expr = lib.attrNames service.checks;
      expected = [
        "clippy"
        "doc"
        "fixture"
        "formatting"
        "testing-files"
        "text-chars"
      ];
    };
    testApps = {
      expr = lib.attrNames service.apps;
      expected = [
        "build-sha"
        "is-tip"
        "move-tag"
        "publish-image"
        "release-version"
        "tag-image"
        "wait-for-build"
      ];
    };
    testAppPrograms = {
      expr = lib.filterAttrs (name: app: baseNameOf app.program != name) service.apps;
      expected = { };
    };
    testNoRegistryNoApps = {
      expr = (serviceWith { registry = null; }).apps;
      expected = { };
    };
    # dockerTools images are Linux-only.
    testNoLinuxNoApps = {
      expr = (serviceWith { system = "aarch64-darwin"; }).apps;
      expected = { };
    };
    testNoImagesNoApps = {
      expr = (serviceWith { images = { }; }).apps;
      expected = { };
    };
    testBuildSha = {
      expr = service.packages.fixture.BUILD_SHA;
      expected = sha;
    };
    testDirtyBuildSha = {
      expr = (serviceWith { self.dirtyRev = "${rev}-dirty"; }).packages.fixture.BUILD_SHA;
      expected = "${sha}-dirty";
    };
    testNoRevBuildSha = {
      expr = (serviceWith { self = { }; }).packages.fixture.BUILD_SHA;
      expected = "dev";
    };
    testMainProgram = {
      expr = service.packages.fixture.meta.mainProgram or null;
      expected = "fixture";
    };
    testNativeLibs = {
      expr =
        map lib.getName
          (serviceWith { nativeLibs = pkgs: [ pkgs.xz ]; }).packages.fixture.buildInputs;
      expected = [ "xz" ];
    };
    testSyncActionsApp = {
      expr = lib.attrNames (actionsProject "pinned").apps;
      expected = [ "sync-actions" ];
    };
    # A framework input that isn't locked from github, such as a local
    # override, or that follows another input's, has no rev to pin to.
    testPathLockNoActions = {
      expr =
        map
          (fixture: [
            ((actionsProject fixture).checks ? actions)
            ((actionsProject fixture).apps ? sync-actions)
          ])
          [
            "path"
            "follows"
          ];
      expected = [
        [
          false
          false
        ]
        [
          false
          false
        ]
      ];
    };
    # A rev or owner that isn't one refuses to evaluate, before it reaches
    # the script.
    testBadRev = {
      expr = (builtins.tryEval (actionsProject "badrev").apps.sync-actions.program).success;
      expected = false;
    };
    # A project that doesn't lock the framework has neither.
    testNoLockNoActions = {
      expr = [
        (service.checks ? actions)
        (service.apps ? sync-actions)
      ];
      expected = [
        false
        false
      ];
    };
    # The roles each role is refused, as docs/architecture.md lists them.
    testCrateRoles = {
      expr = lib.mapAttrs (
        role: crate:
        lib.filter (
          dep:
          findRoleViolations (
            oneOfEach
            // {
              from = crate // {
                dependencies = crate.dependencies or { } // {
                  ${dep} = { };
                };
              };
            }
          ) != [ ]
        ) (lib.attrNames oneOfEach)
      ) oneOfEach;
      expected = {
        inside = [
          "client"
          "impl"
          "wiring"
        ];
        client = [
          "client"
          "impl"
        ];
        impl = [
          "impl"
          "wiring"
        ];
        wiring = [ "impl" ];
        helper = [
          "client"
          "impl"
          "inside"
          "wiring"
        ];
      };
    };
    # A dependency the role doesn't allow is reported with the rule it breaks.
    testCrateRoleMessage = {
      expr = findRoleViolations {
        a = {
          role = "inside";
          dependencies.b = { };
        };
        b.role = "wiring";
      };
      expected = [ "U-FW-ROLE: a: inside must not depend on b, which is wiring" ];
    };
    # A crate that doesn't say its role, or says one there isn't.
    testCrateRoleUnknown = {
      expr =
        map
          (
            crate:
            findRoleViolations {
              a = crate;
            }
          )
          [
            { }
            { role = "outside"; }
          ];
      expected = lib.replicate 2 [
        "U-FW-ROLE: a: package.metadata.uima.role must be one of client, helper, impl, inside, wiring"
      ];
    };
    # An impl is of one client.
    testCrateRoleClients = {
      expr =
        map
          (
            dependencies:
            findRoleViolations {
              a.role = "client";
              b.role = "client";
              impl = {
                role = "impl";
                inherit dependencies;
              };
            }
          )
          [
            { }
            { a = { }; }
            {
              a = { };
              b = { };
            }
          ];
      expected = [
        [ "U-FW-PORT-SPLIT: impl: impl must depend on one client, not 0" ]
        [ ]
        [ "U-FW-PORT-SPLIT: impl: impl must depend on one client, not 2" ]
      ];
    };
    # Every kind of dependency an app builds counts, one renamed in the crate
    # or the workspace too, and a dev-dependency doesn't.
    testCrateRoleDependencies = {
      expr =
        map
          (
            toml:
            findRoleViolationsIn { renamed.package = "w"; } {
              w.role = "wiring";
              a = toml // {
                role = "inside";
              };
            } != [ ]
          )
          [
            { dependencies.w.optional = true; }
            { dependencies.renamed.package = "w"; }
            { dependencies.renamed.workspace = true; }
            { dependencies.w.workspace = true; }
            { build-dependencies.w = { }; }
            { target."cfg(unix)".dependencies.w = { }; }
            { dev-dependencies.w = { }; }
          ];
      expected = [
        true
        true
        true
        true
        true
        true
        false
      ];
    };
    # Only an inside crate is kept from an outside technology; a light crate of
    # another role is kept from a heavy one.
    testCrateRoleOutside = {
      expr = lib.genAttrs [ "inside" "client" ] (
        role:
        lib.concatMap
          (
            dep:
            findRoleViolations {
              a = {
                inherit role;
                dependencies.${dep} = "1";
              };
            }
          )
          [
            "axum"
            "reqwest"
            "sqlx"
            "testcontainers"
            "utoipa"
            "serde"
          ]
      );
      expected = {
        inside =
          map (dep: "U-FW-ROLE: a: inside must not depend on ${dep}, an outside technology") [
            "axum"
            "reqwest"
          ]
          ++ map (dep: "U-FW-ROLE, U-FW-LIGHT: a: inside must not depend on ${dep}, an outside technology") [
            "sqlx"
            "testcontainers"
            "utoipa"
          ];
        client = map (dep: "U-FW-LIGHT: a: a light crate must not depend on ${dep}, which is heavy") [
          "sqlx"
          "testcontainers"
          "utoipa"
        ];
      };
    };
    # A crate of another role that depends on a heavy library, or on a crate
    # marked heavy, is heavy too, and one marked heavy depends on one of them.
    testCrateLight = {
      expr = lib.mapAttrs (_: findRoleViolations) {
        lightOnLibrary.a = {
          role = "wiring";
          dependencies.utoipa = "1";
        };
        lightOnCrate = {
          h = {
            role = "helper";
            heavy = true;
            dependencies.sqlx = "1";
          };
          a = {
            role = "inside";
            dependencies.h = { };
          };
        };
        heavyOnLibrary.a = {
          role = "client";
          heavy = true;
          dependencies.testcontainers = "1";
        };
        heavyOnCrate = {
          h = {
            role = "wiring";
            heavy = true;
            dependencies.utoipa = "1";
          };
          a = {
            role = "wiring";
            heavy = true;
            dependencies.h = { };
          };
        };
        heavyOnNothing.a = {
          role = "wiring";
          heavy = true;
          dependencies.serde = "1";
        };
        notMarked.a = {
          role = "wiring";
          heavy = false;
          dependencies.sqlx = "1";
        };
        heavyInside.a = {
          role = "inside";
          heavy = true;
          dependencies.sqlx = "1";
        };
      };
      expected = {
        lightOnLibrary = [ "U-FW-LIGHT: a: a light crate must not depend on utoipa, which is heavy" ];
        lightOnCrate = [ "U-FW-LIGHT: a: a light crate must not depend on h, which is heavy" ];
        heavyOnLibrary = [ ];
        heavyOnCrate = [ ];
        heavyOnNothing = [ "U-FW-LIGHT: a: heavy, but depends on nothing heavy" ];
        notMarked = [ "U-FW-LIGHT: a: a light crate must not depend on sqlx, which is heavy" ];
        heavyInside = [ "U-FW-ROLE, U-FW-LIGHT: a: inside must not depend on sqlx, an outside technology" ];
      };
    };
    # uima-testing depends on no local crate, though a helper may depend on a
    # helper, and one U-FW-ROLE reports gets no second message.
    testCrateTesting = {
      expr = lib.mapAttrs (_: findRoleViolations) {
        onHelper = {
          h.role = "helper";
          uima-testing = {
            role = "helper";
            dependencies.h = { };
          };
        };
        onLibrary.uima-testing = {
          role = "helper";
          dependencies.assert2 = "1";
        };
        otherHelper = {
          h.role = "helper";
          a = {
            role = "helper";
            dependencies.h = { };
          };
        };
        onInside = {
          i.role = "inside";
          uima-testing = {
            role = "helper";
            dependencies.i = { };
          };
        };
        asWiring = {
          i.role = "inside";
          uima-testing = {
            role = "wiring";
            dependencies.i = { };
          };
        };
      };
      expected = {
        onHelper = [ "U-FW-TESTING: uima-testing: must not depend on h, a crate of this repo" ];
        onLibrary = [ ];
        otherHelper = [ ];
        onInside = [ "U-FW-ROLE: uima-testing: helper must not depend on i, which is inside" ];
        asWiring = [ "U-FW-TESTING: uima-testing: must not depend on i, a crate of this repo" ];
      };
    };
    # A crate without a role isn't also reported by the crates that depend on
    # it.
    testCrateRoleUnknownDependency = {
      expr =
        map
          (
            crate:
            lib.length (findRoleViolations {
              a = crate;
              b = {
                role = "inside";
                dependencies.a = { };
              };
            })
          )
          [
            { }
            { role = "insde"; }
          ];
      expected = [
        1
        1
      ];
    };
    # A crate at crates/<group>/<dir> is named for both, and for the group
    # alone when the two are the same; one in base/ for its directory alone.
    testCrateDirs = {
      expr = findDirViolations {
        "crates/auth/auth" = "uima-auth";
        "crates/auth/postgres-sqlx" = "uima-auth-postgres-sqlx";
        "crates/base/core" = "uima-core";
        "crates/client/http-reqwest" = "uima-client-http-reqwest";
      };
      expected = [ ];
    };
    testCrateDirMessages = {
      expr = findDirViolations {
        "crates/auth/auth" = "uima-auth-auth";
        "crates/auth/postgres-sqlx" = "uima-postgres-sqlx";
        "crates/base/core" = "uima-base-core";
        "crates/lock/lock" = null;
        "crates/queue" = "uima-queue";
        "crates/queue/queue/inner" = "uima-queue-inner";
      };
      expected = [
        "U-FW-CRATE-DIR: crates/auth/auth: package must be uima-auth, not uima-auth-auth"
        "U-FW-CRATE-DIR: crates/auth/postgres-sqlx: package must be uima-auth-postgres-sqlx, not uima-postgres-sqlx"
        "U-FW-CRATE-DIR: crates/base/core: package must be uima-core, not uima-base-core"
        "U-FW-CRATE-DIR: crates/lock/lock: package must be uima-lock, not none"
        "U-FW-CRATE-DIR: crates/queue: a crate must be at crates/<group>/<dir>"
        "U-FW-CRATE-DIR: crates/queue/queue/inner: a crate must be at crates/<group>/<dir>"
      ];
    };
    testAppsHaveDescriptions = {
      expr = lib.filterAttrs (_: app: !(app.meta ? description)) service.apps;
      expected = { };
    };
  };

  # Stand-ins for skopeo and git that log their arguments, and fail on
  # arguments the apps must not pass, noting why in $STUB_BAD, since an app
  # may turn the failure into its own. The registry is a file of
  # `<ref> <digest>` lines; a ref in $STUB_BROKEN fails as an unreachable
  # registry would. A missing ref fails as skopeo does, with exit 2, or
  # with $STUB_MISSING_STATUS.
  stubSkopeo = pkgs.writeShellScriptBin "skopeo" ''
    if [[ $1 != --insecure-policy ]]; then
      echo "skopeo without --insecure-policy" >> "$STUB_BAD"
      exit 3
    fi
    shift
    echo "$*" >> "$STUB_LOG"
    ref=''${*: -1}
    ref=''${ref#docker://}
    if [[ $ref == "''${STUB_BROKEN:-}" ]]; then
      echo "unauthorized: authentication required" >&2
      exit 1
    fi
    case $1 in
      copy)
        if [[ $2 == docker-archive:/dev/stdin ]] && ! gzip -t; then
          echo "the archive isn't gzip" >> "$STUB_BAD"
          exit 3
        fi
        ;;
      inspect)
        if ! line=$(grep "^$ref " "$STUB_REGISTRY"); then
          echo "manifest unknown: manifest unknown" >&2
          exit "''${STUB_MISSING_STATUS:-2}"
        fi
        echo "''${line#* }"
        ;;
    esac
  '';
  # git's origin has main, or the branch in $STUB_BRANCH, at $STUB_TIP, or
  # no such branch when it's empty, and always a branch whose name ends in
  # main; $STUB_GIT_FAIL fails it.
  stubGit = pkgs.writeShellScriptBin "git" ''
    branch=''${STUB_BRANCH:-main}
    if [[ "$*" != "ls-remote origin refs/heads/$branch" ]]; then
      echo "unexpected git $*" >> "$STUB_BAD"
      exit 3
    fi
    if [[ -n ''${STUB_GIT_FAIL:-} ]]; then
      echo "fatal: could not read from remote repository" >&2
      exit 128
    fi
    printf '%s\trefs/heads/old/main\n' ffffffffffffffffffffffffffffffffffffffff
    # From the second call on, the tip is $STUB_TIP_AFTER, when set.
    if [[ -n ''${STUB_TIP_AFTER:-} ]]; then
      if [[ -e $STUB_LOG.git ]]; then
        STUB_TIP=$STUB_TIP_AFTER
      fi
      touch "$STUB_LOG.git"
    fi
    if [[ -n ''${STUB_TIP:-} ]]; then
      printf '%s\trefs/heads/%s\n' "$STUB_TIP" "$branch"
    fi
  '';
  # A stand-in for curl that logs its URL and answers with $STUB_BODY, or
  # fails as an unreachable host does when that is unset.
  stubCurl = pkgs.writeShellScriptBin "curl" ''
    echo "curl $*" >> "$STUB_LOG"
    if [[ -z ''${STUB_BODY:-} ]]; then
      echo "curl: (7) Failed to connect" >&2
      exit 7
    fi
    echo "$STUB_BODY"
  '';
  # The build of `drv` fails, with `text` in its log. `text` is a string, or a
  # list of strings that must all be there.
  failsWith =
    text: drv:
    let
      log = "${pkgs.testers.testBuildFailure drv}/testBuildFailure.log";
    in
    pkgs.runCommand "fails-with" { } ''
      ${lib.concatMapStrings (line: "grep -qF -e ${lib.escapeShellArg line} ${log}\n") (lib.toList text)}
      touch $out
    '';

  # The app from `file`, called with `args`, on the stubs.
  appDrv = lib.callPackageWith (
    pkgs
    // {
      skopeo = stubSkopeo;
      git = stubGit;
      curl = stubCurl;
    }
  );
  appFor = file: args: lib.getExe (appDrv file args);
  publishFor =
    buildSha:
    appFor ./publish-image.nix {
      inherit buildSha;
      registry = "registry.test/owner";
      images = {
        a = pkgs.writeShellScript "stream-a" "echo image-a";
        b = pkgs.writeShellScript "stream-b" "echo image-b";
      };
    };

  # A project with a dash and a misnamed key, written here, as this repo's
  # own checks would fail on it as a file.
  ruleFixture = pkgs.runCommand "rule-fixture" { } ''
    mkdir -p $out/testdata
    printf 'a \xe2\x80\x94 b\n' > $out/README.md
    printf -- '-----BEGIN PRIVATE KEY-----\n' > $out/testdata/key.pem
  '';
  ruleProject = uimaLib.mkRustProject {
    self.outPath = ruleFixture;
    inherit (pkgs.stdenv.hostPlatform) system;
    name = "warning";
    root = ./tests/warning;
  };
in
{
  test-lib =
    if failures == [ ] then
      pkgs.runCommand "test-lib" { } "touch $out"
    else
      throw "flake function tests failed: ${builtins.toJSON failures}";

  # The image has the config, users and files the docs list.
  test-image =
    pkgs.runCommand "test-image"
      {
        nativeBuildInputs = [ pkgs.jq ];
      }
      ''
        mkdir img
        ${service.packages.fixture-image} | tar -xC img
        manifest=img/manifest.json
        config=img/$(jq -r '.[0].Config' $manifest)
        jq -e '.[0].RepoTags == ["fixture:${sha}"]' $manifest
        jq -e '.config.User == "65532:65532"' $config
        jq -e '.config.Entrypoint == ["${service.packages.fixture}/bin/fixture"]' $config
        jq -e '.config.ExposedPorts == {"8080/tcp": {}}' $config
        jq -e '.config.Env | index("FOO=bar") and index("RUST_LOG=info")' $config
        jq -e '.config.Env | index("SSL_CERT_FILE=${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt")' $config
        jq -e '.config.Labels == {
          "org.opencontainers.image.revision": "${sha}",
          "org.opencontainers.image.source": "https://example.test/fixture"
        }' $config

        # The last layer holds the files outside the store.
        root=img/$(jq -r '.[0].Layers[-1]' $manifest)
        tar -tvf $root > files
        grep -q '^drwxrwxrwt .* \./tmp/$' files
        grep -q '^l.* \./etc/ssl/certs/ca-bundle\.crt -> ${pkgs.cacert}/' files
        grep -q '^l.* \./bin/hello -> ${pkgs.hello}/' files
        [[ $(tar -xOf $root ./etc/passwd) == 'app:x:65532:65532::/tmp:/sbin/nologin' ]]
        [[ $(tar -xOf $root ./etc/group) == 'app:x:65532:' ]]

        # The apps push this build, to the registry without its trailing
        # slash.
        publish=${service.apps.publish-image.program}
        grep -q '^sha=${sha}$' $publish
        grep -q '/fixture:$sha"' $publish
        for app in $publish ${service.apps.tag-image.program}; do
          grep -qE "^registry='?registry\.test/owner'?$" $app
        done
        grep -qE "^binaries=\('?fixture'?\)$" ${service.apps.tag-image.program}
        [[ $(${service.apps.build-sha.program}) == ${sha} ]]
        # move-tag moves this build with the service's is-tip and tag-image.
        move=${service.apps.move-tag.program}
        grep -q "^sha=${sha}$" $move
        grep -qF ${service.apps.is-tip.program} $move
        grep -qF ${service.apps.tag-image.program} $move
        # wait-for-build waits for this build, with the service's is-tip.
        wait=${service.apps.wait-for-build.program}
        grep -q "^sha=${sha}$" $wait
        grep -qF ${service.apps.is-tip.program} $wait
        touch $out
      '';

  # The apps push where the docs say, and refuse what they must.
  test-apps =
    pkgs.runCommand "test-apps"
      {
        # A UTF-8 locale, where a range such as [A-Z] can match more than
        # ASCII unless an app sets its own.
        LOCALE_ARCHIVE = "${pkgs.glibcLocales}/lib/locale/locale-archive";
        LANG = "en_US.UTF-8";
        STUB_LOG = "log";
        STUB_BAD = "bad";
        STUB_REGISTRY = "registry";
      }
      ''
        publish=${publishFor sha}
        publish_dirty=${publishFor "${sha}-dirty"}
        tag=${
          appFor ./tag-image.nix {
            registry = "registry.test/owner";
            binaries = [
              "a"
              "b"
            ];
          }
        }
        publish_odd=${
          appFor ./publish-image.nix {
            buildSha = sha;
            registry = "registry.test/o;wner";
            images.a = pkgs.writeShellScript "stream-a" "echo image-a";
          }
        }
        tag_odd=${
          appFor ./tag-image.nix {
            registry = "registry.test/o;wner";
            binaries = [ "a" ];
          }
        }
        move=${
          appFor ./move-tag.nix {
            buildSha = sha;
            isTip = appDrv ./is-tip.nix { };
            tagImage = appDrv ./tag-image.nix {
              registry = "registry.test/owner";
              binaries = [
                "a"
                "b"
              ];
            };
          }
        }
        version=${appFor ./release-version.nix { }}
        is_tip=${appFor ./is-tip.nix { }}
        wait=${
          appFor ./wait-for-build.nix {
            buildSha = sha;
            isTip = appDrv ./is-tip.nix { };
          }
        }
        reg=registry.test/owner

        fail() { echo "FAIL: $*"; cat "$STUB_LOG"; exit 1; }
        # expect <status> <command...>: runs it with an empty log.
        expect() {
          local want=$1 got=0
          shift
          : > "$STUB_LOG"
          : > "$STUB_BAD"
          "$@" > out 2> err || got=$?
          [[ ! -s $STUB_BAD ]] || fail "$*: $(cat "$STUB_BAD")"
          [[ $got == "$want" ]] || fail "$* exited $got, want $want"
        }
        logged() { grep -qxF "$1" "$STUB_LOG" || fail "not run: $1"; }
        no_copy() { ! grep -q '^copy' "$STUB_LOG" || fail "copied"; }

        # publish-image pushes this build under its sha, and nothing else.
        expect 0 $publish
        logged "copy docker-archive:/dev/stdin docker://$reg/a:${sha}"
        logged "copy docker-archive:/dev/stdin docker://$reg/b:${sha}"
        [[ $(grep -c . "$STUB_LOG") == 2 ]] || fail "pushed more than the sha"
        expect 1 $publish latest
        no_copy
        expect 1 $publish_dirty
        no_copy
        STUB_BROKEN=$reg/a:${sha} expect 1 $publish

        # tag-image copies the sha to each tag, on every image.
        printf '%s\n' "$reg/a:${sha} sha256:a" "$reg/b:${sha} sha256:b" > "$STUB_REGISTRY"
        long=$(printf 'a%.0s' {1..128})
        expect 0 $tag ${sha} latest "$long" x Latest
        [[ $(grep -c '^copy' "$STUB_LOG") == 8 ]] || fail "copied more than the tags"
        for image in a b; do
          logged "copy docker://$reg/$image:${sha} docker://$reg/$image:latest"
          logged "copy docker://$reg/$image:${sha} docker://$reg/$image:x"
          logged "copy docker://$reg/$image:${sha} docker://$reg/$image:Latest"
          logged "copy docker://$reg/$image:${sha} docker://$reg/$image:$long"
        done

        # Not a sha, not a tag, or nothing to tag. The registry has the
        # refs, so only the check refuses them.
        for image in a b; do
          printf "%s\n" "$reg/$image:${sha}-dirty sha256:$image" "$reg/$image:${rev} sha256:$image" >> "$STUB_REGISTRY"
        done
        for bad in ${sha}-dirty 0123 ${rev}; do
          expect 1 $tag "$bad" latest
          no_copy
        done
        for bad in a/b a:b .x -x "a$long"; do
          expect 1 $tag ${sha} latest "$bad"
          no_copy
        done
        expect 1 $tag ${sha}
        expect 1 $tag --no-overwrite ${sha}

        # Without --no-overwrite a tag moves; with it, a tag on another image
        # is refused, and one on the same image is a re-run.
        echo "$reg/b:1.2.3 sha256:other" >> "$STUB_REGISTRY"
        expect 0 $tag ${sha} 1.2.3
        logged "copy docker://$reg/b:${sha} docker://$reg/b:1.2.3"
        expect 1 $tag --no-overwrite ${sha} 1.2.4 1.2.3
        no_copy
        echo "$reg/a:1.2.5 sha256:a" >> "$STUB_REGISTRY"
        expect 0 $tag --no-overwrite ${sha} 1.2.5
        logged "copy docker://$reg/b:${sha} docker://$reg/b:1.2.5"

        # A tag or a build that can't be looked up is refused.
        STUB_BROKEN=$reg/b:1.2.6 expect 1 $tag --no-overwrite ${sha} 1.2.6
        no_copy
        # Only skopeo's status says a tag is missing, not the message.
        STUB_MISSING_STATUS=1 expect 1 $tag --no-overwrite ${sha} 1.2.6
        no_copy
        STUB_BROKEN=$reg/b:${sha} expect 1 $tag ${sha} latest
        no_copy
        grep -q unauthorized err || fail "the registry's error isn't shown"

        # A missing build is refused before anything is tagged.
        echo "$reg/a:${sha} sha256:a" > "$STUB_REGISTRY"
        expect 1 $tag ${sha} latest
        no_copy
        grep -qF "$reg/b:${sha} is missing" err || fail "the missing build isn't named"

        # The registry reaches skopeo as written, even with shell characters.
        odd='registry.test/o;wner'
        echo "$odd/a:${sha} sha256:a" > "$STUB_REGISTRY"
        expect 0 $publish_odd
        logged "copy docker-archive:/dev/stdin docker://$odd/a:${sha}"
        expect 0 $tag_odd ${sha} latest
        logged "copy docker://$odd/a:${sha} docker://$odd/a:latest"

        # release-version reads a release tag's version.
        for ref in v1.2.3 refs/tags/v1.2.3; do
          expect 0 $version "$ref"
          [[ $(cat out) == 1.2.3 ]] || fail "$ref gave $(cat out)"
        done
        for bad in 1.2.3 v1.2 v1.2.3-rc1 v1.2.3rc v1x2x3 refs/heads/v1.2.3 xv1.2.3 ""; do
          expect 1 $version "$bad"
        done
        expect 1 $version
        expect 1 $version v1.2.3 v1.2.4

        # is-tip: true at main's tip, false elsewhere, and fails when it
        # can't tell.
        tip() { expect 0 $is_tip main "$1"; [[ $(cat out) == "$2" ]] || fail "$1 gave $(cat out)"; }
        export STUB_TIP=${rev}
        tip ${sha} true
        tip ${rev} true
        tip ffffffffffff false
        tip 3456789abcde false
        tip 0123456789abffffffffffffffffffffffffffff false
        for bad in ${sha}-dirty 0123456789a ${rev}0 0123456789AB; do
          expect 1 $is_tip main "$bad"
        done
        expect 1 $is_tip main
        expect 1 $is_tip main ${sha} extra
        STUB_GIT_FAIL=1 expect 1 $is_tip main ${sha}
        STUB_TIP= expect 1 $is_tip main ffffffffffff

        # move-tag tags this build at the branch's tip, and only with the
        # tags given; leaves the tags when the branch has moved on, and
        # fails when it can't tell or a tag is bad, tip or not.
        printf '%s\n' "$reg/a:${sha} sha256:a" "$reg/b:${sha} sha256:b" > "$STUB_REGISTRY"
        copies() { [[ $(grep -c '^copy' "$STUB_LOG") == "$1" ]] || fail "copied other than $1 times"; }
        expect 0 $move main latest edge
        copies 4
        for image in a b; do
          logged "copy docker://$reg/$image:${sha} docker://$reg/$image:latest"
          logged "copy docker://$reg/$image:${sha} docker://$reg/$image:edge"
        done
        # A tag already on an older image moves.
        printf '%s\n' "$reg/a:latest sha256:old" "$reg/b:latest sha256:old" >> "$STUB_REGISTRY"
        expect 0 $move main latest
        copies 2
        logged "copy docker://$reg/a:${sha} docker://$reg/a:latest"
        logged "copy docker://$reg/b:${sha} docker://$reg/b:latest"
        STUB_BRANCH=release expect 0 $move release latest
        copies 2
        moved=ffffffffffffffffffffffffffffffffffffffff
        STUB_TIP=$moved expect 0 $move main latest
        no_copy
        grep -q "main has moved on" out || fail "move-tag doesn't say main moved on"
        STUB_GIT_FAIL=1 expect 1 $move main latest
        STUB_TIP= expect 1 $move main latest
        for tip in ${rev} $moved; do
          STUB_TIP=$tip expect 1 $move main
          grep -q usage err || fail "no usage at $tip"
          for bad in --no-overwrite -x "bad tag" "" a:b é; do
            STUB_TIP=$tip expect 1 $move main latest "$bad"
            no_copy
          done
        done
        # A build that isn't a commit's isn't moved to.
        for move_build in ${
          lib.concatMapStringsSep " "
            (
              buildSha:
              appFor ./move-tag.nix {
                inherit buildSha;
                isTip = appDrv ./is-tip.nix { };
                tagImage = appDrv ./tag-image.nix {
                  registry = "registry.test/owner";
                  binaries = [ "a" ];
                };
              }
            )
            [
              "${sha}-dirty"
              "dev"
            ]
        }; do
          expect 1 $move_build main latest
          no_copy
        done
        # A failing tag-image fails it.
        : > "$STUB_REGISTRY"
        expect 1 $move main latest

        # wait-for-build waits at the branch's tip until the URL serves this
        # build, fails when the timeout passes first, and has nothing to
        # wait for once the branch has moved on.
        url=https://dev.test/healthcheck
        STUB_BODY='{"status":"healthy","sha":"${sha}"}' expect 0 $wait main $url
        logged "curl -sSfL --max-time 10 -- $url"
        STUB_BODY='{"sha":"${sha}"}' expect 0 $wait --timeout 0 main $url
        STUB_BODY='{"sha":"ffffffffffff"}' expect 1 $wait --timeout 0 main $url
        grep -q "still serves ffffffffffff after 0s, not ${sha}" err || fail "wait-for-build doesn't name what is served"
        STUB_BODY= expect 1 $wait --timeout 0 main $url
        grep -q "still serves nothing" err || fail "wait-for-build doesn't say nothing is served"
        STUB_BODY='not json' expect 1 $wait --timeout 0 main $url
        STUB_BODY='{"status":"healthy"}' expect 1 $wait --timeout 0 main $url
        grep -q "still serves nothing" err || fail "wait-for-build takes a missing sha for one"
        # No poll waits past the timeout.
        logged "curl -sSfL --max-time 1 -- $url"
        # A branch that moves on during the wait leaves it to the newer run.
        rm -f "$STUB_LOG.git"
        STUB_TIP=${rev} STUB_TIP_AFTER=$moved STUB_BODY='{"sha":"ffffffffffff"}' expect 0 $wait --timeout 0 main $url
        grep -q "main has moved on" out || fail "wait-for-build fails after main moved on"
        rm -f "$STUB_LOG.git"
        STUB_TIP=$moved STUB_BODY='{"sha":"ffffffffffff"}' expect 0 $wait main $url
        grep -q "main has moved on" out || fail "wait-for-build doesn't say main moved on"
        ! grep -q '^curl' "$STUB_LOG" || fail "wait-for-build waited after main moved on"
        STUB_GIT_FAIL=1 expect 1 $wait main $url
        for args in "" "main" "main $url extra" "--timeout main $url" "--timeout x main $url" "--timeout -1 main $url" "--timeout 1000000 main $url"; do
          # shellcheck disable=SC2086
          expect 1 $wait $args
        done

        touch $out
      '';

  # Emoji, em and en dashes, curly quotes and the ellipsis character are
  # fine in code, also in a file whose name holds `md`, in test data, in
  # backticks, and, all but emoji, in Chinese, as are `--` and symbols that
  # aren't emoji, such as a check mark.
  # A fence with an info string doesn't close a block.
  test-rule-text-passes = ruleCheckPrints "test-rule-text-passes" "text" ''
    put docs/a.md 'Run `a \xe2\x80\x94 b` with --all.\n\n````markdown\n```\n\xe2\x80\x9cx\xe2\x80\x9d\n```\n````\n\n~~~\n\xe2\x9c\x85\n~~~\n'
    put docs/tree.md 'crates/\n\xe2\x94\x94\xe2\x94\x80\xe2\x94\x80 base/ \xe2\x86\x92 \xe2\x9c\x93 \xe2\x98\x85\n'
    put docs/a.zh-TW.md '\xe7\x94\xa8\xe2\x80\x94\xe2\x80\x94\xe3\x80\x8c\xe2\x80\x9cx\xe2\x80\x9d\xe2\x80\xa6\xe2\x80\xa6\n'
    put src/a.rs 'let s = "\xe2\x80\x94 \xf0\x9f\xa6\x80";\nlet c = \x27\xe2\x80\xa6\x27; // ends with `\xe2\x80\xa6`\n/// `\xe2\x80\x98`\n'
    put a.sql 'SELECT \x27\xe2\x80\x94\x27; -- a comment\n'
    put a.nix 'x = "\xe2\x80\x94"; # `\xe2\x80\x94`\n'
    put a.txt '\xe2\x80\x94\n'
    put src/cmd.rs 'let s = "\xe2\x80\x94";\n'
    put crates/a/b/testdata/a.md '\xf0\x9f\x8e\x89 \xe2\x80\x94\n'
    put docs/nested.md '```\n```rust\n\xe2\x80\x9c\n```\n'
  '' "";
  # Each is found on its own line, in Markdown, in Markdown after a code
  # block, also one whose fence ends in CRLF, is indented in a list item or
  # holds a fence of the other character, in a file after one that ends in an
  # open block, in Markdown in a zh-TW/ dir, as only a `*.zh-TW.md` name is
  # Chinese, in a file whose name awk could take for an assignment, and in a
  # comment line of each kind of file read.
  test-rule-text-fails =
    ruleCheckPrints "test-rule-text-fails" "text"
      ''
        put docs/a.md 'a \xe2\x80\x94 b\n```\nx\n```\n\xe2\x80\x9cquoted\xe2\x80\x9d `\xe2\x80\x94`\n\xe2\x9c\x85 done\n\xe2\x80\x98\n\xe2\x80\x9c\n'
        put docs/b.zh-TW.md '\xf0\x9f\x8e\x89 \xe2\x80\x94\n'
        put docs/crlf.md '```\r\nx\r\n```\r\n\xe2\x80\x94\r\n'
        put docs/list.md '- x\n\n  ```text\n  a \xe2\x80\x94 b\n  ```\n\xe2\x80\x94\n'
        put docs/tilde.md '```\n~~~\n\xe2\x80\x94\n```\n\xe2\x80\x94\n'
        put docs/a0.md '```\nx\n'
        put docs/a1.md '\xe2\x80\x94\n'
        put docs/rules/docs.md '\xe2\x80\x94\n'
        put docs/zh-TW/a.md '\xe2\x80\x94\n'
        put src/a.rs '// a \xe2\x80\x93 b\n    /// it\xe2\x80\x99s\n//! wait\xe2\x80\xa6\n'
        put a.nix '  # a \xe2\x80\x94 b\n'
        put a.toml '# a \xe2\x80\x94 b\n# \xe2\x9d\xa4\xef\xb8\x8f\n'
        put a.sql '-- a \xe2\x80\x94 b\n'
        put a.yaml '# \xe2\xad\x90 \xe2\x80\x94\n'
        put a.yml '# \xe2\x80\x9d\n'
        put justfile '# a \xe2\x80\x94 b\n'
        put .gitignore '# a \xe2\x80\x94 b\n'
        put .envrc '# a \xe2\x80\x94 b\n'
        put x=y.md '\xe2\x80\x94\n'
      ''
      ''
        U-NO-DASH: .envrc:1: an em or en dash
        U-NO-DASH: .gitignore:1: an em or en dash
        U-NO-DASH: a.nix:1: an em or en dash
        U-NO-DASH: a.sql:1: an em or en dash
        U-NO-DASH: a.toml:1: an em or en dash
        U-NO-EMOJI: a.toml:2: an emoji
        U-NO-EMOJI: a.yaml:1: an emoji
        U-NO-DASH: a.yaml:1: an em or en dash
        U-ASCII-PUNCT: a.yml:1: a curly quote or the ellipsis character
        U-NO-DASH: docs/a.md:1: an em or en dash
        U-ASCII-PUNCT: docs/a.md:5: a curly quote or the ellipsis character
        U-NO-EMOJI: docs/a.md:6: an emoji
        U-ASCII-PUNCT: docs/a.md:7: a curly quote or the ellipsis character
        U-ASCII-PUNCT: docs/a.md:8: a curly quote or the ellipsis character
        U-NO-DASH: docs/a1.md:1: an em or en dash
        U-NO-EMOJI: docs/b.zh-TW.md:1: an emoji
        U-NO-DASH: docs/crlf.md:4: an em or en dash
        U-NO-DASH: docs/list.md:6: an em or en dash
        U-NO-DASH: docs/rules/docs.md:1: an em or en dash
        U-NO-DASH: docs/tilde.md:5: an em or en dash
        U-NO-DASH: docs/zh-TW/a.md:1: an em or en dash
        U-NO-DASH: justfile:1: an em or en dash
        U-NO-DASH: src/a.rs:1: an em or en dash
        U-ASCII-PUNCT: src/a.rs:2: a curly quote or the ellipsis character
        U-ASCII-PUNCT: src/a.rs:3: a curly quote or the ellipsis character
        U-NO-DASH: x=y.md:1: an em or en dash
      '';

  # Tests in the module's `tests`, and keys in testdata/ named `test-only-*`;
  # a key outside testdata/, such as one in a doc, isn't one to rename. An
  # attribute named like `path` and `#[path]` outside Rust aren't found.
  test-rule-test-files-passes = ruleCheckPrints "test-rule-test-files-passes" "test-files" ''
    put crates/a/b/src/tests.rs '#[test]\nfn a() {}\n'
    put crates/a/b/src/lib.rs '#[cfg(test)]\nmod tests;\n// `#[path]` is never used.\n#[cfg_attr(test, derive(Debug))]\n#[pathological]\nstruct A;\n'
    put crates/a/b/src/mod.txt '#[path = "x.rs"]\n'
    put crates/a/b/src/keys.rs 'const KEY: &str = "-----BEGIN EC PRIVATE KEY-----";\n'
    put crates/a/b/README.md 'A key starts with -----BEGIN PRIVATE KEY-----.\n'
    put crates/a/b/testdata/test-only-key.pem '-----BEGIN PRIVATE KEY-----\n'
    put crates/a/b/testdata/public.pem '-----BEGIN PUBLIC KEY-----\n'
    put crates/a/b/testdata/notes.txt 'BEGIN PRIVATE KEY\n'
  '' "";
  test-rule-test-files-fails =
    ruleCheckPrints "test-rule-test-files-fails" "test-files"
      ''
        put crates/a/b/src/lib.rs '\n\n\n\n\n\n\n\n#[path = "x.rs"]\nmod a;\n#[path = "y.rs"]\nmod b;\n    #[path = "z.rs"]\nmod c;\n#[cfg_attr(test, path = "w.rs")]\nmod d;\n#[ path = "v.rs" ]\nmod e;\n'
        put crates/a/b/src/parse_test.rs '\n'
        put crates/a/b/src/z_test.rs '\n'
        put crates/a/b/src/a_test.rs '\n'
        put crates/a/b/tests/store_tests.rs '\n'
        put nix/x_test.rs '\n'
        put crates/a/b/testdata/key.pem '-----BEGIN RSA PRIVATE KEY-----\n'
        put crates/a/b/testdata/key.asc '-----BEGIN PGP PRIVATE KEY BLOCK-----\n'
        put crates/a/b/testdata/only-test-key.pem '-----BEGIN PRIVATE KEY-----\n'
        put crates/a/b/testdata/a-test-only-key.pem '-----BEGIN PRIVATE KEY-----\n'
        put src/lib.rs '#[path = "x.rs"]\nmod a;\n'
        put testdata/key.pem '-----BEGIN PRIVATE KEY-----\n'
        put testdata/sub/testdata/key.pem '-----BEGIN PRIVATE KEY-----\n'
        put crates/app/testdata/key.pem '-----BEGIN PRIVATE KEY-----\n'
      ''
      ''
        U-NO-TEST-PATH: crates/a/b/src/lib.rs:9: a #[path] attribute
        U-NO-TEST-PATH: crates/a/b/src/lib.rs:11: a #[path] attribute
        U-NO-TEST-PATH: crates/a/b/src/lib.rs:13: a #[path] attribute
        U-NO-TEST-PATH: crates/a/b/src/lib.rs:15: a #[path] attribute
        U-NO-TEST-PATH: crates/a/b/src/lib.rs:17: a #[path] attribute
        U-NO-TEST-PATH: src/lib.rs:1: a #[path] attribute
        U-NO-TEST-PATH: crates/a/b/src/a_test.rs: tests in a file named for a topic
        U-NO-TEST-PATH: crates/a/b/src/parse_test.rs: tests in a file named for a topic
        U-NO-TEST-PATH: crates/a/b/src/z_test.rs: tests in a file named for a topic
        U-NO-TEST-PATH: crates/a/b/tests/store_tests.rs: tests in a file named for a topic
        U-NO-TEST-PATH: nix/x_test.rs: tests in a file named for a topic
        U-TEST-ONLY-KEY: crates/a/b/testdata/a-test-only-key.pem: a private key not named test-only-*
        U-TEST-ONLY-KEY: crates/a/b/testdata/key.asc: a private key not named test-only-*
        U-TEST-ONLY-KEY: crates/a/b/testdata/key.pem: a private key not named test-only-*
        U-TEST-ONLY-KEY: crates/a/b/testdata/only-test-key.pem: a private key not named test-only-*
        U-TEST-ONLY-KEY: crates/app/testdata/key.pem: a private key not named test-only-*
        U-TEST-ONLY-KEY: testdata/key.pem: a private key not named test-only-*
        U-TEST-ONLY-KEY: testdata/sub/testdata/key.pem: a private key not named test-only-*
      '';

  # A crate in crates/<group>/ records its migrations in
  # `_uima_<group>_migrations`; a name built at run time isn't checked.
  test-rule-migrations-tables-passes =
    ruleCheckPrints "test-rule-migrations-tables-passes" "migrations-tables"
      ''
        put crates/lock/postgres-sqlx/src/lib.rs 'm.dangerous_set_table_name("_uima_lock_migrations");\n'
        put crates/client/sqlite-sqlx/src/lib.rs 'm.dangerous_set_table_name(format!("{p}_{}", t));\n'
      ''
      "";
  test-rule-migrations-tables-fails =
    ruleCheckPrints "test-rule-migrations-tables-fails" "migrations-tables"
      ''
        put crates/lock/postgres-sqlx/src/lib.rs '\nm.dangerous_set_table_name("_uima_locks_migrations");\n\n\n\n\n\n\n\nm.dangerous_set_table_name("_lock_migrations");\n'
        put crates/queue/queue/src/lib.rs 'm.dangerous_set_table_name("_sqlx_migrations");\n'
      ''
      ''
        U-FW-MIGRATIONS-TABLE: crates/lock/postgres-sqlx/src/lib.rs:2: _uima_locks_migrations, not _uima_lock_migrations
        U-FW-MIGRATIONS-TABLE: crates/lock/postgres-sqlx/src/lib.rs:10: _lock_migrations, not _uima_lock_migrations
        U-FW-MIGRATIONS-TABLE: crates/queue/queue/src/lib.rs:1: _sqlx_migrations, not _uima_queue_migrations
      '';

  # The index lists each rule of docs/rules/, in name order, then of the
  # architecture, but not README's example or one in a code block, which only
  # a bare fence of its kind at least as long closes. A rule ends at any
  # heading, and has a `|` escaped and its width counted in characters.
  # `--check` passes on the index and fails on one that differs. A rule with
  # no Level or How to check, or one README doesn't list, a heading like a
  # rule's that isn't one, or a code block never closed fails the build.
  test-rule-index-builds =
    let
      ruleIndex = lib.getExe (pkgs.callPackage ./rule-index.nix { });
      expected = pkgs.writeText "expected-index" ''
        # Rule index

        <!-- Generated by `just rule-index` from the rules themselves; edit the rules, not this file. -->

        Every rule in `docs/rules/` and `docs/architecture.md`, with its level and how it is checked.
        [README](README.md) says what each means.

        | ID       | Rule                | Level    | Check            | File                                  |
        | -------- | ------------------- | -------- | ---------------- | ------------------------------------- |
        | U-A      | Do `a`              | must     | manual           | [a.md](a.md)                          |
        | U-B-2    | Do b                | should   | partly automated | [b.md](b.md)                          |
        | U-C-PIPE | Use `a\|b` or café  | must     | manual           | [c.md](c.md)                          |
        | U-FW-ARC | Lay crates out well | consider | automated        | [architecture.md](../architecture.md) |
      '';
    in
    pkgs.runCommand "test-rule-index-builds" { } ''
      mkdir -p fixture/docs/rules
      cd fixture
      printf '%s\n' '### U-EXAMPLE: An example' "" '- **Level**: must.' '- **How to check**: manual.' > docs/rules/README.md
      printf '%s\n' '### U-B-2: Do b' "" '- **Level**: should.' '- **How to check**: partly automated.' > docs/rules/b.md
      printf '%s\n' '# A' "" '### U-A: Do `a`' "" '- **Level**: must.' '- **How to check**: manual.' "" '### Not a rule' "" '- **Level**: should.' > docs/rules/a.md
      printf '%s\n' '### U-C-PIPE: Use `a|b` or café' "" '- **Level**: must.' '- **How to check**: manual.' "" '```markdown' '```rust' '~~~' '### U-FENCED: An example' '````' '~~~' '### U-TILDE: An example' '~~~' '````' '```' '### U-LONG: An example' '````' "" '## Later' "" '- **Level**: should.' > docs/rules/c.md
      printf '%s\n' '### U-FW-ARC: Lay crates out well' "" '- **Level**: consider.' '- **How to check**: automated.' > docs/architecture.md
      ${ruleIndex} > ../out
      diff ${expected} ../out
      ${ruleIndex} --write
      ${ruleIndex} --check
      echo stale >> docs/rules/index.md
      status=0
      ${ruleIndex} --check > ../out 2>&1 || status=$?
      [[ $status == 1 ]]
      grep -qF 'run `just rule-index`' ../out
      printf '%s\n' '###U-F: Do f' > docs/rules/d.md
      status=0
      ${ruleIndex} > ../out 2>&1 || status=$?
      [[ $status == 1 ]]
      grep -qF 'docs/rules/d.md:1: a rule heading not of the form' ../out
      printf '%s\n' '### U-D: Do d' "" '- **How to check**: manual.' '### U-E: Do e' "" '- **Level**: must.' '### U-H: Do h' "" '- **Level**: Must.' '- **How to check**: manual.' '### U-I: Do i' "" '- **Level**: must.' '- **How to check**: by hand.' > docs/rules/d.md
      status=0
      ${ruleIndex} > ../out 2>&1 || status=$?
      [[ $status == 1 ]]
      grep -qF 'docs/rules/d.md: U-D has no Level or How to check' ../out
      grep -qF 'docs/rules/d.md: U-E has no Level or How to check' ../out
      grep -qF "docs/rules/d.md: U-H has a Level or How to check README doesn't list" ../out
      grep -qF "docs/rules/d.md: U-I has a Level or How to check README doesn't list" ../out
      printf '%s\n' '```' '### U-G: Do g' > docs/rules/d.md
      printf '%s\n' '~~~' >> docs/architecture.md
      status=0
      ${ruleIndex} > ../out 2>&1 || status=$?
      [[ $status == 1 ]]
      grep -qF 'docs/rules/d.md: a code block opened with ``` is never closed' ../out
      grep -qF 'docs/architecture.md: a code block opened with ~~~ is never closed' ../out
      touch $out
    '';

  # The check that reads crates/ fails, rather than finds nothing, when
  # there is none to read.
  test-rule-no-crates = pkgs.runCommand "test-rule-no-crates" { } ''
    mkdir fixture
    cd fixture
    status=0
    ${lib.getExe (pkgs.callPackage ./rule-checks.nix { })} migrations-tables > ../out 2>&1 || status=$?
    cat ../out
    [[ $status != 0 ]]
    grep -q crates ../out
    touch $out
  '';

  # An `images` key that isn't a binary fails the image build.
  test-missing-binary =
    failsWith "no binary nope"
      (serviceWith {
        images.nope = { };
      }).packages.nope-image;

  # The cargo-sort program sorts, nested Cargo.toml files too: an unsorted
  # member fails the check.
  test-cargo-sort =
    failsWith "member/Cargo.toml"
      (uimaLib.mkRustProject {
        self.outPath = ./tests/unsorted;
        inherit (pkgs.stdenv.hostPlatform) system;
        name = "unsorted";
        root = ./tests/unsorted;
      }).checks.formatting;

  # cargo-sort and taplo leave a sorted Cargo.toml as it is: groups stay
  # apart, and arrays keep taplo's indent.
  test-cargo-sort-sorted =
    (uimaLib.mkRustProject {
      self.outPath = ./tests/sorted;
      inherit (pkgs.stdenv.hostPlatform) system;
      name = "sorted";
      root = ./tests/sorted;
    }).checks.formatting;

  # Clippy denies warnings, in the tests too: a crate with one fails the
  # check.
  test-clippy =
    failsWith "len_zero"
      (uimaLib.mkRustProject {
        self.outPath = ./tests/warning;
        inherit (pkgs.stdenv.hostPlatform) system;
        name = "warning";
        root = ./tests/warning;
      }).checks.clippy;

  # rustdoc's warnings are errors, and the failure names the rule. A crate
  # with a link that doesn't resolve fails the check, for that link.
  test-doc =
    failsWith [ "unresolved link to `Missing`" "U-DOC-LINKS" ]
      (uimaLib.mkRustProject {
        self.outPath = ./tests/warning;
        inherit (pkgs.stdenv.hostPlatform) system;
        name = "warning";
        root = ./tests/warning;
      }).checks.doc;

  # A project's text-chars and testing-files checks read its own files.
  test-text-chars = failsWith "U-NO-DASH: README.md:1" ruleProject.checks.text-chars;
  test-testing-files = failsWith "U-TEST-ONLY-KEY: testdata/key.pem" ruleProject.checks.testing-files;

  # The dev shell's pkg-config finds the `nativeLibs`, and only them.
  test-dev-shell =
    let
      shell = (serviceWith { nativeLibs = pkgs: [ pkgs.xz ]; }).devShell;
    in
    pkgs.runCommand "test-dev-shell"
      {
        inherit (shell) nativeBuildInputs buildInputs;
      }
      ''
        pkg-config --exists liblzma
        ! pkg-config --exists zlib
        touch $out
      '';

  # The actions check passes when every framework action is at the locked
  # rev, and names each one that isn't.
  test-actions-pinned = (actionsProject "pinned").checks.actions;
  test-actions-stale = failsWith "checkout@3333333333333333333333333333333333333333" (actionsProject "stale")
  .checks.actions;
  test-actions-stale-branch = failsWith "registry-login@main" (actionsProject "stale").checks.actions;
  # One stale ref fails its line, even next to a pinned one.
  test-actions-stale-beside = failsWith "b@5555555555555555555555555555555555555555" (actionsProject "stale")
  .checks.actions;
  # Another owner's or host's actions fail, whatever their ref.
  test-actions-foreign-owner = failsWith "attacker/uima-framework" (actionsProject "foreign")
  .checks.actions;
  test-actions-foreign-host = failsWith "evil.example" (actionsProject "foreign").checks.actions;
  test-actions-foreign-repo = failsWith "not-uima-framework" (actionsProject "foreign")
  .checks.actions;

  # sync-actions pins every framework action to the locked rev, whatever
  # its ref, and leaves other actions alone.
  test-sync-actions =
    let
      sync = (actionsProject "stale").apps.sync-actions.program;
    in
    pkgs.runCommand "test-sync-actions" { } ''
      cp -r ${./tests/actions-stale}/. .
      chmod -R u+w .
      ${sync}
      grep -q 'registry-login@1111111111111111111111111111111111111111 # a comment' .github/workflows/ci.yaml
      grep -qF 'checkout@1111111111111111111111111111111111111111, with: {}}' .forgejo/workflows/main.yml
      grep -q 'checkout@1111111111111111111111111111111111111111$' .forgejo/workflows/main.yml
      ${sync} --check
      grep -q 'actions/cache@2222222222222222222222222222222222222222' .github/workflows/ci.yaml
      test "$(grep -o 'actions/[a-z-]*@1111111111111111111111111111111111111111' .forgejo/workflows/main.yml | wc -l)" = 6
      # A workflows directory that is a link fails the check, also where
      # the link leads nowhere, as in the check's copy of the repo.
      mv .forgejo/workflows .forgejo/real
      ln -s /nonexistent .forgejo/workflows
      if ${sync} --check 2>/dev/null; then
        echo "sync-actions --check passed with a linked workflows directory" >&2
        exit 1
      fi
      rm .forgejo/workflows
      mv .forgejo/real .forgejo/workflows
      # A workflow behind a link, or one it can't read, fails the check.
      ln -s /nonexistent .github/workflows/dangling.yaml
      if ${sync} --check 2>/dev/null; then
        echo "sync-actions --check passed with a link" >&2
        exit 1
      fi
      rm .github/workflows/dangling.yaml
      touch .github/workflows/unreadable.yaml
      chmod 000 .github/workflows/unreadable.yaml
      if ${sync} --check 2>/dev/null; then
        echo "sync-actions --check passed with an unreadable workflow" >&2
        exit 1
      fi
      if ${sync} extra 2>/dev/null; then
        echo "sync-actions took an argument" >&2
        exit 1
      fi
      touch $out
    '';
}
