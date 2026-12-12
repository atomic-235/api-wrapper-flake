# api-wrapper-flake

A generic authenticated HTTP client. The point is **credential isolation**:
the caller (human or agent) supplies a profile, method, path and payload; the
credentials arrive on **stdin** from `sops` and never appear in argv, the
environment, or the tool's output.

No provider-specific commands. Twilio, Stripe, GitHub, whatever — it is a raw
HTTP request with auth applied from a profile.

## Model

- **Profiles** (`profiles.json`): base URL, auth scheme, default headers.
- **Secrets** (stdin JSON): a flat object; profile auth points at key names.
- **Request**: `api-wrapper <profile> <METHOD> <path> [options]`.
- **Placeholders**: `{SECRET_NAME}` in path, query, headers, form values and
  payload are replaced with values from the stdin JSON. The caller never needs
  to know the account SID or key.

## Config

Default path: `$API_PROFILES`, else `$XDG_CONFIG_HOME/api-wrapper/profiles.json`,
else `~/.config/api-wrapper/profiles.json`. See `profiles.example.json`.

```json
{
  "secrets_root": "~/projects/personal/dotfiles/nix/secrets",
  "profiles": {
    "twilio": {
      "base_url": "https://api.twilio.com",
      "secrets": "twilio.yaml",
      "auth": {
        "type": "basic",
        "username": "TWILIO_API_KEY",
        "password": "TWILIO_API_SECRET"
      },
      "headers": { "Accept": "application/json" }
    }
  }
}
```

`secrets_root` and `secrets` are wrapper metadata: the binary ignores them, the
wrapper uses them to decide which sops file to decrypt. `secrets` is a filename
relative to `secrets_root`; absolute paths and `..` are rejected. Auth types:
`none`, `basic` (`username`, `password`), `bearer` (`token`), `header` (`name`,
`value`), `query` (`name`, `value`). Every referenced name is a key in the
stdin secrets object.

## Secrets

```bash
sops decrypt --output-type json secrets/twilio.yaml | api-wrapper ...
```

The document is a flat object:

```json
{
  "TWILIO_API_KEY": "SK...",
  "TWILIO_API_SECRET": "...",
  "TWILIO_ACCOUNT_SID": "AC..."
}
```

## Usage (through the wrapper)

```bash
# List profiles / inspect one (prints key names, never values)
api-wrapper profiles
api-wrapper show twilio

# Account and balance
api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}.json'
api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Balance.json'

# Lookup (basic is free; line type/status are paid)
api-wrapper twilio-lookups GET '/PhoneNumbers/%2B971502660212?Fields=line_type_intelligence,line_status'

# Voice: speak a message (form-encoded, TwiML body)
api-wrapper twilio POST '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Calls.json' \
    --form From=+16105357599 \
    --form To=+971567466465 \
    --form 'Twiml=<Response><Say voice="alice">Alarm</Say></Response>'

# Verify OTP
api-wrapper twilio-verify POST '/Services/VAxxxxxxxxxxxxxxxx/Verifications' \
    --form To=+971567466465 --form Channel=sms

# Pricing
api-wrapper twilio-pricing GET '/Voice/Countries/AE'
```

Options: `--payload JSON`, `--form K=V` (repeatable), `--query K=V`,
`--header K=V`, `--base URL` (override profile base), `--raw`.

Output is pretty-printed JSON when the response parses as JSON, otherwise raw.
HTTP errors print `HTTP <status>: <body>` and exit non-zero.

**Direct binary use** (no wrapper) still works; pipe the sops file yourself:

```bash
sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Balance.json'
```

## dotfiles integration (generic, one wrapper for every provider)

The wrapper is provider-agnostic: the profile names its sops file in
`profiles.json`, the wrapper decrypts that file and pipes it to the binary.
Adding an API is a config + sops-file change, not a wrapper change.

Create one sops file per provider (the existing `nix/.sops.yaml` rule
`secrets/.*\.yaml$` covers all of them):

```bash
cd ~/projects/personal/dotfiles/nix
sops secrets/twilio.yaml
# TWILIO_ACCOUNT_SID: AC...
# TWILIO_API_KEY: SK...
# TWILIO_API_SECRET: ...

sops secrets/example.yaml
# EXAMPLE_API_KEY: ...
```

Then point the profiles at them:

```json
{
  "secrets_root": "~/projects/personal/dotfiles/nix/secrets",
  "profiles": {
    "twilio": { "base_url": "https://api.twilio.com", "secrets": "twilio.yaml", "...": "..." },
    "example-bearer": { "base_url": "https://api.example.com", "secrets": "example.yaml", "...": "..." }
  }
}
```

Wire the flake and one generic wrapper:

```nix
# nix/flake.nix — inputs
api-wrapper-flake = {
  url = "github:atomic-235/api-wrapper-flake";
  inputs.nixpkgs.follows = "nixpkgs";
};

# nix/flake.nix — overlays
api-wrapper-flake.overlays.default
```

```nix
# nix/home/scripts.nix
apiWrapperPkg = pkgs.api-wrapper;

# API wrapper — reads the profile's sops file from the config, decrypts it,
# and pipes it to the Rust CLI. The agent calls
# `api-wrapper <profile> <METHOD> <path>`; secrets are never visible to it.
(writeScript "api-wrapper" {
  checkPhase = "skip";
  text = ''
    bin=${apiWrapperPkg}/bin/api-wrapper

    case "''${1:-}" in
      profiles|show|help|--help|-h|--version|-V) exec "$bin" "$@";;
    esac

    profiles="''${API_PROFILES:-${config.home.homeDirectory}/.config/api-wrapper/profiles.json}"
    profile="''${1:-}"
    if [ -z "$profile" ]; then
      echo "usage: api-wrapper <profile> <METHOD> <path>" >&2
      exit 1
    fi

    file="$(${pkgs.jq}/bin/jq -r --arg p "$profile" \
      '.profiles[$p].secrets // empty' "$profiles")"
    if [ -z "$file" ]; then
      printf '{}' | "$bin" "$@"
      exit $?
    fi
    case "$file" in
      /*|*..*) echo "api-wrapper: secrets must be relative" >&2; exit 1;;
    esac

    root="$(${pkgs.jq}/bin/jq -r '.secrets_root // empty' "$profiles")"
    [ -n "$root" ] || root="''${SECRETS_DIR:-${config.home.homeDirectory}/projects/personal/dotfiles/nix/secrets}"
    case "$root" in
      "~") root="$HOME" ;;
      "~/"*) root="$HOME/''${root#\~/}" ;;
    esac

    path="$root/$file"
    if [ ! -f "$path" ]; then
      echo "api-wrapper: no sops file $path" >&2
      exit 1
    fi

    ${pkgs.sops}/bin/sops decrypt --output-type json "$path" | "$bin" "$@"
  '';
})
```

Usage carries no sops prefix:

```bash
api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Balance.json'
api-wrapper example-bearer GET '/v1/things'
```

Adding a provider: create `secrets/<name>.yaml`, add a profile with
`"secrets": "<name>.yaml"`, done. No wrapper or code edits.

The sops file comes from the user-owned `profiles.json`, never from argv or an
environment variable. Paths are relative to `secrets_root`; absolute paths and
`..` are rejected. Do not add an `API_SOPS_FILE` escape hatch: that lets the
agent point the wrapper at `ai.yaml` and exfiltrate unrelated secrets in a
request body.

The standalone `apiw` script in this repo implements the same logic for
non-Nix use.

This repo is not wired into `../dotfiles` yet: the flake input would break
evaluation until the GitHub repo exists. Push it, then apply the patch above.

## Why stdin

Anything in argv is visible in `ps`, shell history, and process listings.
Anything in the environment is inherited by child processes and readable from
`/proc`. A pipe from `sops` keeps the secret in memory of the two processes
that need it.

## Install

```nix
{
  inputs.api-wrapper-flake.url = "github:atomic-235/api-wrapper-flake";
}
```

```nix
{ inputs, pkgs, ... }:
{
  home.packages = [ inputs.api-wrapper-flake.packages.${pkgs.system}.default ];
}
```

Before the first CI release, `.#default` has no published asset to fetch; build
from source with `nix build .#static`.

## Known gaps

- One request per invocation; no pagination helpers.
- No multipart/file uploads.
- No retries or OAuth token refresh.
- Auth is applied verbatim; provider-specific signing (AWS SigV4, OAuth1) is
  out of scope.
