# SPDX-FileCopyrightText: 2022-2026 TII (SSRC) and the Ghaf contributors
# SPDX-License-Identifier: Apache-2.0
{
  writeShellApplication,
  lib,
  # Rust tools
  cargo,
  # Go tools
  go,
  # Python tools
  uv,
  python3,
  # Node.js tools (for potential future use)
  nodejs,
  # Generic tools
  git,
  gawk,
  jq,
  findutils,
  gnugrep,
  gnused,
  coreutils,
  # Nix tools
  nix,
  nix-prefetch,
  nix-prefetch-git,
}:

writeShellApplication {
  name = "update-deps";

  meta = {
    description = "Automatically update dependencies for all packages in the repository";
    license = lib.licenses.asl20;
    platforms = lib.platforms.linux;
    mainProgram = "update-deps";
  };

  # Add all necessary tools for different package managers
  runtimeInputs = [
    # Rust ecosystem
    cargo
    # Go ecosystem
    go
    # Python ecosystem
    uv
    python3
    # Node.js ecosystem (for future packages)
    nodejs
    # Nix tools
    nix
    nix-prefetch
    nix-prefetch-git
    # System tools
    git
    gawk
    jq
    findutils
    gnugrep
    gnused
    coreutils
  ];

  text = ''
    set -euo pipefail

    # Parse command line arguments
    UPGRADE_SOURCE=false
    REFRESH_FORTIVPN_HASHES=false

    while [[ $# -gt 0 ]]; do
      case $1 in
        -u|--upgrade)
          UPGRADE_SOURCE=true
          shift
          ;;
        --refresh-fortivpn-hashes)
          REFRESH_FORTIVPN_HASHES=true
          shift
          ;;
        -h|--help)
          echo "Usage: update-deps [OPTIONS]"
          echo ""
          echo "Automatically update dependencies for all packages in the repository."
          echo "Run it after bumping the flake inputs (nix flake update): Rust packages"
          echo "using libcosmic are pinned to the libcosmic of nixpkgs' cosmic-settings."
          echo ""
          echo "OPTIONS:"
          echo "  -u, --upgrade                   Upgrade source dependencies (not just lock files)"
          echo "      --refresh-fortivpn-hashes   Refresh only FortiVPN's pinned Git hashes"
          echo "  -h, --help                      Show this help message"
          echo ""
          echo "Examples:"
          echo "  update-deps                            # Update lock files only (safe)"
          echo "  update-deps --upgrade                  # Upgrade source dependencies (potentially breaking)"
          echo "  update-deps --refresh-fortivpn-hashes  # Refresh FortiVPN's pinned Git hashes"
          echo ""
          exit 0
          ;;
        *)
          echo "Unknown option: $1"
          echo "Use --help for usage information"
          exit 1
          ;;
      esac
    done

    if [[ "$REFRESH_FORTIVPN_HASHES" == "true" && "$UPGRADE_SOURCE" == "true" ]]; then
      echo "--refresh-fortivpn-hashes and --upgrade cannot be combined" >&2
      exit 1
    fi

    # Colors for output
    RED='\033[0;31m'
    GREEN='\033[0;32m'
    YELLOW='\033[1;33m'
    BLUE='\033[0;34m'
    PURPLE='\033[0;35m'
    NC='\033[0m' # No Color

    # Function to print colored output
    log() {
      local color=$1
      shift
      echo -e "''${color}[update-deps]''${NC} $*"
    }

    # Function to detect package type and return update strategy
    detect_package_type() {
      local dir=$1

      if [[ -f "$dir/Cargo.toml" ]]; then
        echo "rust"
      elif [[ -f "$dir/go.mod" ]]; then
        echo "go"
      elif [[ -f "$dir/pyproject.toml" ]]; then
        echo "python"
      elif [[ -f "$dir/package.json" ]]; then
        echo "nodejs"
      elif [[ -f "$dir/requirements.txt" ]]; then
        echo "python-legacy"
      else
        echo "unknown"
      fi
    }

    # Function to update Rust dependencies
    update_rust_deps() {
      local dir=$1
      local snapshot
      log "$BLUE" "Updating Rust dependencies in $dir"

      (
        cd "$dir"
        if [[ -f "Cargo.toml" ]]; then
          # Restored if the libcosmic pin fails, so a package is never left with
          # a Cargo.toml and Cargo.lock that disagree
          snapshot=$(mktemp -d)
          cp Cargo.toml "$snapshot/"
          if [[ -f "Cargo.lock" ]]; then
            cp Cargo.lock "$snapshot/"
          fi

          if [[ "$UPGRADE_SOURCE" == "true" ]]; then
            log "$PURPLE" "UPGRADE MODE: Updating source dependencies in Cargo.toml"

            if command -v cargo-upgrade >/dev/null 2>&1; then
              log "$YELLOW" "Running cargo upgrade..."
              cargo upgrade || log "$RED" "cargo upgrade failed (upstream dependency conflicts?), continuing..."
            else
              log "$RED" "cargo-upgrade not available, falling back to manual upgrade"
              log "$YELLOW" "Consider installing cargo-edit: cargo install cargo-edit"
              log "$YELLOW" "Manually review Cargo.toml for version updates"
            fi
          fi

          log "$YELLOW" "Running cargo update..."
          cargo update

          # cargo update moves libcosmic to its latest master; pin it back
          if grep -q 'name = "libcosmic"' Cargo.lock; then
            if ! pin_libcosmic; then
              log "$RED" "Could not pin libcosmic to ''${LIBCOSMIC_REV:0:7} in $dir"
              log "$RED" "Restoring Cargo.toml and Cargo.lock, skipping $dir"
              cp "$snapshot/Cargo.toml" Cargo.toml
              if [[ -f "$snapshot/Cargo.lock" ]]; then
                cp "$snapshot/Cargo.lock" Cargo.lock
              fi
              rm -rf "$snapshot"
              echo "$dir" >> "$SKIPPED_FILE"
              exit 0
            fi
          fi

          # Refresh crane outputHashes in default.nix if it has them
          if [[ -f "default.nix" ]]; then
            update_rust_output_hashes "$dir"
          fi

          rm -rf "$snapshot"
          log "$GREEN" "Rust dependencies updated successfully"
        else
          log "$RED" "No Cargo.toml found in $dir"
          return 1
        fi
      )
    }

    # COSMIC applets must use the libcosmic of the COSMIC release they run
    # under, or they read theme/config keys that the desktop does not provide.
    # Revisions of nixpkgs' cosmic-settings, set in main().
    LIBCOSMIC_REV=""
    COSMIC_PANEL_REV=""

    # Look up a crate's git revision in a Cargo.lock
    lock_rev() {
      grep -A2 "^name = \"$2\"$" "$1" | grep -oP 'source = "git\+[^#"]*#\K[0-9a-f]+' | head -1
    }

    # Pin libcosmic (and cosmic-panel, if used) in the current Rust package
    pin_libcosmic() {
      log "$YELLOW" "Pinning libcosmic to ''${LIBCOSMIC_REV:0:7} (nixpkgs cosmic-settings)..."
      cargo update -p libcosmic --precise "$LIBCOSMIC_REV" || return 1
      if grep -q 'name = "cosmic-panel-config"' Cargo.lock; then
        cargo update -p cosmic-panel-config --precise "$COSMIC_PANEL_REV" || return 1
      fi
    }

    # Function to refresh crane outputHashes in a Rust package's default.nix
    #
    # Crane needs a hash for every git dependency in Cargo.lock. Without one it
    # falls back to `builtins.fetchGit { allRefs = true; }` at evaluation time,
    # which mirrors every ref the remote advertises (GitHub serves refs/pull/*)
    # and prints the whole fetch to the eval log. The hashes therefore have to
    # be refreshed whenever cargo update moves a git revision.
    update_rust_output_hashes() (
      local dir=$1
      shift
      local nix_file="$dir/default.nix"

      if [[ ! -f "$nix_file" ]]; then
        if (( $# > 0 )); then
          log "$RED" "Missing $nix_file" >&2
          return 1
        fi
        return 0
      fi

      # Only packages that vendor git dependencies carry the block
      if ! grep -q "outputHashes" "$nix_file"; then
        if (( $# > 0 )); then
          log "$RED" "Missing outputHashes block in $nix_file" >&2
          return 1
        fi
        log "$YELLOW" "No outputHashes found in $nix_file, skipping..."
        return 0
      fi

      local lockfiles=("$@")
      if (( $# == 0 )); then
        if [[ ! -f "$dir/Cargo.lock" ]]; then
          log "$YELLOW" "No Cargo.lock found in $dir, skipping outputHashes..."
          return 0
        fi
        lockfiles=("$dir/Cargo.lock")
      fi

      local sources
      sources=$(sed -n 's/^source = "\(git+[^"[:space:]]*\)"$/\1/p' "''${lockfiles[@]}" | sort -u)
      # FortiVPN's external lockfiles must use keys that match Crane's decoded sources.
      if (( $# > 0 )) && [[ "$sources" == *%* ]]; then
        log "$RED" "Percent-encoded Git sources need Crane's decoded hash keys" >&2
        return 1
      fi

      log "$YELLOW" "Updating crane outputHashes in $nix_file..."

      local entries_file staged=""
      entries_file=$(mktemp) || return 1
      trap 'rm -f -- "$entries_file" ''${staged:+"$staged"}' EXIT

      local source body head_part url rev hash
      while IFS= read -r source; do
        [[ -n "$source" ]] || continue
        # Cargo.lock records git sources as git+<url>[?params]#<rev>
        body=''${source#git+}
        rev=''${body##*#}
        head_part=''${body%%#*}
        url=''${head_part%%\?*}

        log "$YELLOW" "Prefetching $url at ''${rev:0:7}..."

        # Same fetch options as the fetchgit derivation crane builds. Run outside
        # the repository: --fetch-lfs runs `git lfs install`, which fails on the
        # repository's pre-commit hooks.
        hash=$(cd / && nix-prefetch-git --quiet --fetch-submodules --fetch-lfs \
          --url "$url" --rev "$rev" 2>/dev/null \
          | grep -oP '"hash": "\K[^"]+' || true)

        if [[ -z "$hash" ]]; then
          log "$RED" "Failed to prefetch $url at $rev"
          log "$YELLOW" "Leaving outputHashes in $nix_file untouched"
          return 1
        fi

        printf '      "%s" = "%s";\n' "$source" "$hash" >> "$entries_file"
      done <<< "$sources"

      # Stage on the same filesystem so the completed rewrite can be moved atomically.
      staged=$(mktemp "$dir/.output-hashes.XXXXXX") || return 1

      # An empty attrset is written as `outputHashes = { };`, so normalise it to
      # the block form before splicing the freshly computed entries into it
      if ! sed 's/outputHashes = { };/outputHashes = {\n    };/' "$nix_file" | awk -v entries="$entries_file" '
        /^[[:space:]]*outputHashes = \{[[:space:]]*$/ {
          print
          while ((status = getline line < entries) > 0) print line
          if (status < 0) exit 1
          blocks++
          in_block = 1
          next
        }
        in_block && /^[[:space:]]*\};[[:space:]]*$/ { in_block = 0; print; next }
        in_block { next }
        { print }
        END { if (in_block || blocks != 1) exit 1 }
      ' > "$staged"; then
        log "$RED" "Could not rewrite outputHashes in $nix_file" >&2
        return 1
      fi
      chmod --reference="$nix_file" "$staged" || return 1
      mv -fT -- "$staged" "$nix_file" || return 1

      # Line lengths change with the hashes, so hand the result back to treefmt
      local repo_root
      repo_root=$(git rev-parse --show-toplevel 2>/dev/null || echo "$PWD")
      if ! (cd "$repo_root" && nix fmt -- "$nix_file" >/dev/null 2>&1); then
        log "$YELLOW" "Could not run nix fmt on $nix_file, format it manually"
      fi

      log "$GREEN" "Updated outputHashes in $nix_file"
    )

    refresh_fortivpn_hashes() {
      local repo_root=$1
      local dir="$repo_root/packages/rust/ghaf-fortivpn"
      if [[ "$REFRESH_FORTIVPN_HASHES" != "true" && ! -f "$dir/default.nix" ]]; then
        return 0
      fi

      local src
      src=$(nix flake prefetch --json --no-update-lock-file --inputs-from "$repo_root" \
        flake:ghaf-fortivpn | jq -er '.storePath')
      update_rust_output_hashes "$dir" "$src/gui/Cargo.lock" "$src/service/Cargo.lock"
    }

    # Function to update Go dependencies
    update_go_deps() {
      local dir=$1
      log "$BLUE" "Updating Go dependencies in $dir"

      (
        cd "$dir"
        if [[ -f "go.mod" ]]; then
          if [[ "$UPGRADE_SOURCE" == "true" ]]; then
            log "$PURPLE" "UPGRADE MODE: Updating source dependencies in go.mod"
            log "$YELLOW" "Running go get -u (upgrading to latest compatible versions)..."
            go get -u ./...
          else
            log "$YELLOW" "Running go get -u (patch updates only)..."
            go get -u=patch ./...
          fi

          log "$YELLOW" "Running go mod tidy..."
          go mod tidy

          # Update vendorHash in default.nix if it exists
          if [[ -f "default.nix" ]]; then
            update_go_vendor_hash "$dir"
          fi

          log "$GREEN" "Go dependencies updated successfully"
        else
          log "$RED" "No go.mod found in $dir"
          return 1
        fi
      )
    }

    # Function to update vendorHash in Go package default.nix
    update_go_vendor_hash() {
      local dir=$1
      local nix_file="$dir/default.nix"

      if [[ ! -f "$nix_file" ]]; then
        return 0
      fi

      # Check if the file contains vendorHash
      if ! grep -q "vendorHash" "$nix_file"; then
        log "$YELLOW" "No vendorHash found in $nix_file, skipping..."
        return 0
      fi

      log "$YELLOW" "Updating vendorHash in $nix_file..."

      # First, set vendorHash to lib.fakeHash to trigger a rebuild
      sed -i 's/vendorHash = ".*";/vendorHash = lib.fakeHash;/' "$nix_file"

      # Try to build and capture the correct hash
      local build_output
      local correct_hash

      # Get pname from the nix file
      local pkg_pname
      pkg_pname=$(grep -oP 'pname\s*=\s*"\K[^"]+' "$nix_file" | head -1)

      # Get directory name
      local dir_name
      dir_name=$(basename "$dir")

      # Try to find the repo root
      local repo_root
      repo_root=$(git rev-parse --show-toplevel 2>/dev/null || echo "$PWD")

      # Try multiple package names: directory name first, then pname
      local pkg_names=("$dir_name")
      if [[ -n "$pkg_pname" && "$pkg_pname" != "$dir_name" ]]; then
        pkg_names+=("$pkg_pname")
      fi

      for pkg_name in "''${pkg_names[@]}"; do
        log "$YELLOW" "Computing correct vendorHash for $pkg_name..."

        # Try to build and extract the hash from error message
        build_output=$(cd "$repo_root" && nix build ".#$pkg_name" 2>&1 || true)

        # Extract the "got:" hash from the error message
        correct_hash=$(echo "$build_output" | grep -oP "got:\s+\K(sha256-[A-Za-z0-9+/=]+)" | head -1)

        if [[ -n "$correct_hash" ]]; then
          log "$GREEN" "Found correct vendorHash: $correct_hash"
          # Update the vendorHash with the correct value (use | as delimiter to avoid issues with /)
          sed -i "s|vendorHash = lib.fakeHash;|vendorHash = \"$correct_hash\";|" "$nix_file"
          log "$GREEN" "Updated vendorHash in $nix_file"
          return 0
        fi
      done

      log "$RED" "Failed to determine correct vendorHash"
      log "$YELLOW" "Please manually update vendorHash in $nix_file"
      # Restore the original if we couldn't get the hash
      sed -i 's/vendorHash = lib.fakeHash;/vendorHash = ""; # TODO: Update this hash/' "$nix_file"
    }

    # Function to update Python dependencies (modern pyproject.toml)
    update_python_deps() {
      local dir=$1
      log "$BLUE" "Updating Python dependencies in $dir"

      (
        cd "$dir"
        if [[ -f "pyproject.toml" ]]; then
          if [[ "$UPGRADE_SOURCE" == "true" ]]; then
            log "$PURPLE" "UPGRADE MODE: Upgrading source dependencies in pyproject.toml"
            log "$YELLOW" "Running uv lock --upgrade to upgrade all dependencies..."
            if uv lock --upgrade 2>/dev/null; then
              log "$GREEN" "Python dependencies upgraded with uv"
            else
              log "$YELLOW" "uv lock --upgrade failed, trying uv sync --upgrade..."
              uv sync --upgrade 2>/dev/null || log "$YELLOW" "uv sync --upgrade also failed, manual review recommended"
            fi
          else
            log "$YELLOW" "Running uv lock to update lock files..."
            if uv lock 2>/dev/null; then
              log "$GREEN" "Python lock file updated with uv"
            else
              log "$YELLOW" "uv lock failed, manual review recommended"
            fi
          fi

          log "$GREEN" "Python dependencies processing completed"
        else
          log "$RED" "No pyproject.toml found in $dir"
          return 1
        fi
      )
    }

    # Function to update Node.js dependencies
    update_nodejs_deps() {
      local dir=$1
      log "$BLUE" "Updating Node.js dependencies in $dir"

      (
        cd "$dir"
        if [[ -f "package.json" ]]; then
          if [[ "$UPGRADE_SOURCE" == "true" ]]; then
            log "$PURPLE" "UPGRADE MODE: Upgrading source dependencies in package.json"
            log "$YELLOW" "Running npm upgrade..."
            npm upgrade
          else
            log "$YELLOW" "Running npm update..."
            npm update
          fi

          log "$GREEN" "Node.js dependencies updated successfully"
        else
          log "$RED" "No package.json found in $dir"
          return 1
        fi
      )
    }

    # Function to handle legacy Python packages
    update_python_legacy() {
      local dir=$1
      log "$BLUE" "Found legacy Python package in $dir"
      log "$YELLOW" "Legacy requirements.txt detected - consider migrating to pyproject.toml"
      log "$YELLOW" "Manual dependency updates may be required"
    }

    # Function to update dependencies for a single package
    update_package_deps() {
      local package_dir=$1
      local package_type

      # Skip if not a directory
      [[ -d "$package_dir" ]] || return 0

      # Skip hidden directories and known non-package directories
      local basename
      basename=$(basename "$package_dir")
      [[ "$basename" =~ ^\..*$ ]] && return 0
      [[ "$basename" == "overlays.nix" ]] && return 0
      [[ "$basename" == "flake-module.nix" ]] && return 0
      [[ "$basename" == "default.nix" ]] && return 0

      log "$BLUE" "Checking package: $package_dir"

      # Detect package type
      package_type=$(detect_package_type "$package_dir")

      case "$package_type" in
        rust)
          update_rust_deps "$package_dir"
          ;;
        go)
          update_go_deps "$package_dir"
          ;;
        python)
          update_python_deps "$package_dir"
          ;;
        nodejs)
          update_nodejs_deps "$package_dir"
          ;;
        python-legacy)
          update_python_legacy "$package_dir"
          ;;
        unknown)
          log "$YELLOW" "Unknown package type in $package_dir, skipping..."
          ;;
      esac
    }

    # Function to recursively find and update packages
    find_and_update_packages() {
      local search_dir=$1
      local max_depth=''${2:-3}

      log "$GREEN" "Searching for packages in $search_dir (max depth: $max_depth)"

      # Find all directories up to max depth that might contain packages
      local dirs
      readarray -t dirs < <(find "$search_dir" -maxdepth "$max_depth" -type d)

      for dir in "''${dirs[@]}"; do
        # Check if this directory contains package files
        local has_package_files=false

        if [[ -f "$dir/Cargo.toml" ]] || \
           [[ -f "$dir/go.mod" ]] || \
           [[ -f "$dir/pyproject.toml" ]] || \
           [[ -f "$dir/package.json" ]] || \
           [[ -f "$dir/requirements.txt" ]]; then
          has_package_files=true
        fi

        if [[ "$has_package_files" == "true" ]]; then
          update_package_deps "$dir"
        fi
      done
    }

    # Main function
    main() {
      if [[ "$UPGRADE_SOURCE" == "true" ]]; then
        log "$PURPLE" "Starting dependency update process in UPGRADE MODE..."
        log "$YELLOW" "⚠️  WARNING: This will upgrade source dependencies and may introduce breaking changes!"
        log "$YELLOW" "⚠️  Please review changes carefully and test builds before committing."
      elif [[ "$REFRESH_FORTIVPN_HASHES" == "true" ]]; then
        log "$GREEN" "Refreshing FortiVPN's pinned Git hashes..."
      else
        log "$GREEN" "Starting dependency update process (lock files only)..."
      fi

      # Get the repository root (assumes we're running from within the repo)
      local repo_root
      if git rev-parse --show-toplevel >/dev/null 2>&1; then
        repo_root=$(git rev-parse --show-toplevel)
      else
        repo_root=$(pwd)
        log "$YELLOW" "Not in a git repository, using current directory: $repo_root"
      fi

      log "$GREEN" "Repository root: $repo_root"

      refresh_fortivpn_hashes "$repo_root"
      if [[ "$REFRESH_FORTIVPN_HASHES" == "true" ]]; then
        return
      fi

      # Packages skipped because their libcosmic pin could not be resolved
      local SKIPPED_FILE
      SKIPPED_FILE=$(mktemp)

      if grep -rqs --include=Cargo.lock 'name = "libcosmic"' "$repo_root/packages"; then
        local cosmic_src
        cosmic_src=$(nix build --no-link --print-out-paths --inputs-from "$repo_root" nixpkgs#cosmic-settings.src)
        LIBCOSMIC_REV=$(lock_rev "$cosmic_src/Cargo.lock" libcosmic)
        COSMIC_PANEL_REV=$(lock_rev "$cosmic_src/Cargo.lock" cosmic-panel-config)
        log "$GREEN" "COSMIC applets will be pinned to nixpkgs cosmic-settings: libcosmic ''${LIBCOSMIC_REV:0:7}, cosmic-panel ''${COSMIC_PANEL_REV:0:7}"
      fi

      # Look for packages directory
      local packages_dir="$repo_root/packages"
      if [[ -d "$packages_dir" ]]; then
        log "$GREEN" "Found packages directory: $packages_dir"
        find_and_update_packages "$packages_dir" 4
      else
        log "$YELLOW" "No packages directory found, searching entire repository"
        find_and_update_packages "$repo_root" 3
      fi

      log "$GREEN" "Dependency update process completed!"

      if [[ -s "$SKIPPED_FILE" ]]; then
        log "$RED" "⚠️  Skipped packages, left unchanged and needing manual attention:"
        while IFS= read -r skipped; do
          log "$RED" "      - $skipped"
        done < "$SKIPPED_FILE"
      fi
      rm -f "$SKIPPED_FILE"

      if [[ "$UPGRADE_SOURCE" == "true" ]]; then
        log "$YELLOW" "⚠️  UPGRADE MODE was used - please review ALL changes and test builds!"
      else
        log "$YELLOW" "Lock files updated - please review changes and test builds before committing."
        log "$BLUE" "Tip: Use --upgrade flag to also upgrade source dependencies (potentially breaking)"
      fi
    }

    # Run main function
    main "$@"
  '';
}
