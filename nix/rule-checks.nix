# The ways the files in the current directory break U-NO-EMOJI, U-NO-DASH,
# U-ASCII-PUNCT (docs/rules/docs.md), U-NO-TEST-PATH, U-TEST-ONLY-KEY
# (docs/rules/testing.md) and U-FW-MIGRATIONS-TABLE (docs/architecture.md),
# one message each. `rule-checks <check>` prints the messages of one check,
# and fails when there are any. `text` and `test-files` read any project's
# layout; `migrations-tables` reads this repo's crates/.
{
  writeShellApplication,
  coreutils,
  findutils,
  gawk,
  gnugrep,
  gnused,
}:
writeShellApplication {
  name = "rule-checks";
  runtimeInputs = [
    coreutils
    findutils
    gawk
    gnugrep
    gnused
  ];
  # The patterns match bytes: UTF-8 characters are written as their bytes,
  # and [A-Z] matches ASCII only.
  runtimeEnv.LC_ALL = "C";
  text = ''
    # A command that fails in a check's `$(...)`, such as grep reading a
    # missing crates/, fails the script rather than leaving its output short.
    shopt -s inherit_errexit

    # grep, where finding nothing isn't a failure.
    matches() {
      grep "$@" || (($? == 1))
    }

    # U-NO-EMOJI, U-NO-DASH and U-ASCII-PUNCT, in Markdown outside code, and
    # in the comment lines of code and of the files commented with `#`. A
    # testdata/ holds values the code handles.
    text() {
      # The program's `$` are awk's, not the shell's.
      # shellcheck disable=SC2016
      find . -type f \( -name '*.md' -o -name '*.rs' -o -name '*.nix' -o -name '*.toml' \
        -o -name '*.sql' -o -name '*.yaml' -o -name '*.yml' -o -name justfile -o -name .envrc \
        -o -name .gitignore \) ! -path '*/testdata/*' \
        -printf './%P\0' | sort -z | xargs -0 -r awk '
          BEGIN {
            # Any character from U+1F000 to U+1FFFF, U+FE0F, which shows the one
            # before it as an emoji, and the characters below U+1F000 shown
            # as emoji without it (Emoji_Presentation), as UTF-8 bytes.
            emoji = "\xF0\x9F|\xEF\xB8\x8F|\xE2\x8C[\x9A\x9B]|\xE2\x8F[\xA9-\xAC\xB0\xB3]" \
              "|\xE2\x97[\xBD\xBE]|\xE2\x98[\x94\x95]|\xE2\x99[\x88-\x93\xBF]" \
              "|\xE2\x9A[\x93\xA1\xAA\xAB\xBD\xBE]|\xE2\x9B[\x84\x85\x8E\x94\xAA\xB2\xB3\xB5\xBA\xBD]" \
              "|\xE2\x9C[\x85\x8A\x8B\xA8]|\xE2\x9D[\x8C\x8E\x93-\x95\x97]|\xE2\x9E[\x95-\x97\xB0\xBF]" \
              "|\xE2\xAC[\x9B\x9C]|\xE2\xAD[\x90\x95]"
          }
          # A file is passed as ./<path>, as awk takes an argument such as x=y.md
          # for an assignment.
          FNR == 1 {
            file = substr(FILENAME, 3)
            fence = ""
            md = FILENAME ~ /\.md$/
            # Chinese has these dashes, quotes and ellipses as punctuation of
            # its own.
            zh = FILENAME ~ /\.zh-TW\.md$/
            marker = FILENAME ~ /\.rs$/ ? "//" : FILENAME ~ /\.sql$/ ? "--" : "#"
          }
          # A fence opens a code block, and one of the same character at least
          # as long closes it.
          md && match($0, /^[ \t]*(```+|~~~+)/) {
            run = substr($0, RSTART, RLENGTH)
            sub(/^[ \t]*/, "", run)
            if (fence == "") {
              fence = run
            } else if (substr(run, 1, 1) == substr(fence, 1, 1) && length(run) >= length(fence) && $0 ~ /^[ \t]*[`~]+[ \t\r]*$/) {
              fence = ""
            }
            next
          }
          md && fence != "" { next }
          !md {
            code = $0
            sub(/^[ \t]+/, "", code)
            if (index(code, marker) != 1) {
              next
            }
          }
          {
            line = $0
            gsub(/`[^`]*`/, "", line)
            if (line ~ emoji) {
              print "U-NO-EMOJI: " file ":" FNR ": an emoji"
            }
            # U+2013 and U+2014.
            if (!zh && line ~ /\xE2\x80[\x93\x94]/) {
              print "U-NO-DASH: " file ":" FNR ": an em or en dash"
            }
            # U+2018, U+2019, U+201C, U+201D and U+2026.
            if (!zh && line ~ /\xE2\x80[\x98\x99\x9C\x9D\xA6]/) {
              print "U-ASCII-PUNCT: " file ":" FNR ": a curly quote or the ellipsis character"
            }
          }
        '
    }

    # U-NO-TEST-PATH, for a `#[path]` attribute that starts its line, also
    # in a `cfg_attr` on that line, and U-TEST-ONLY-KEY, for a private key in
    # a testdata/. grep -r without a directory reads the current one, and
    # prints paths without `./`.
    test_files() {
      matches -rnE --include='*.rs' -e '^[[:space:]]*#\[[[:space:]]*(path[[:space:]]*[]=]|cfg_attr\(.*[(,][[:space:]]*path[[:space:]]*=)' | sort -t: -k1,1 -k2,2n |
        sed -E 's/^([^:]*:[0-9]*):.*/U-NO-TEST-PATH: \1: a #[path] attribute/'
      find . -type f \( -name '*_test.rs' -o -name '*_tests.rs' \) -printf '%P\n' | sort |
        sed 's/.*/U-NO-TEST-PATH: &: tests in a file named for a topic/'
      # A testdata/ inside another is read with the outer one.
      mapfile -t testdata < <(find . -type d -name testdata -printf '%P\n' -prune)
      if ((''${#testdata[@]} > 0)); then
        matches -rlE -e '-----BEGIN [A-Z ]*PRIVATE KEY[A-Z ]*-----' -- "''${testdata[@]}" | sort |
          while read -r file; do
            if [[ ''${file##*/} != test-only-* ]]; then
              echo "U-TEST-ONLY-KEY: $file: a private key not named test-only-*"
            fi
          done
      fi
    }

    # U-FW-MIGRATIONS-TABLE, for each table name given as a literal.
    migrations_tables() {
      matches -rnoE --include='*.rs' 'dangerous_set_table_name\("[^"]*"\)' crates |
        sort -t: -k1,1 -k2,2n | while IFS=: read -r file line call; do
          group=''${file#crates/}
          group=''${group%%/*}
          table=''${call#*\"}
          table=''${table%\"*}
          if [[ $table != "_uima_''${group}_migrations" ]]; then
            echo "U-FW-MIGRATIONS-TABLE: $file:$line: $table, not _uima_''${group}_migrations"
          fi
        done
    }

    case ''${1-} in
      text) out=$(text) ;;
      test-files) out=$(test_files) ;;
      migrations-tables) out=$(migrations_tables) ;;
      *)
        echo "usage: rule-checks text|test-files|migrations-tables" >&2
        exit 2
        ;;
    esac
    if [[ -n $out ]]; then
      echo "$out"
      exit 1
    fi
  '';
}
