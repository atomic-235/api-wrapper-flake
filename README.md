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
  "profiles": {
    "twilio": {
      "base_url": "https://api.twilio.com",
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

Auth types: `none`, `basic` (`username`, `password`), `bearer` (`token`),
`header` (`name`, `value`), `query` (`name`, `value`). Every referenced name is
a key in the stdin secrets object.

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

## Usage

```bash
# List profiles / inspect one (prints key names, never values)
api-wrapper profiles
api-wrapper show twilio

# Account and balance
sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}.json'

sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Balance.json'

# Lookup (basic is free; line type/status are paid)
sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio-lookups GET '/PhoneNumbers/%2B971502660212?Fields=line_type_intelligence,line_status'

# Voice: speak a message (form-encoded, TwiML body)
sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio POST '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Calls.json' \
      --form From=+16105357599 \
      --form To=+971567466465 \
      --form 'Twiml=<Response><Say voice="alice">Alarm</Say></Response>'

# Verify OTP
sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio-verify POST '/Services/VAxxxxxxxxxxxxxxxx/Verifications' \
      --form To=+971567466465 --form Channel=sms

# Pricing
sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio-pricing GET '/Voice/Countries/AE'
```

Options: `--payload JSON`, `--form K=V` (repeatable), `--query K=V`,
`--header K=V`, `--base URL` (override profile base), `--raw`.

Output is pretty-printed JSON when the response parses as JSON, otherwise raw.
HTTP errors print `HTTP <status>: <body>` and exit non-zero.

## dotfiles integration (same pattern as `telegram`)

The binary is meant to sit behind the same wrapper shape as
`dotfiles/nix/home/scripts.nix` uses for telegram: sops decrypts a group file
and pipes it straight into the tool, so the secret is never in argv, never in
the environment, and never in the agent's view.

Create the group file first (the existing `nix/.sops.yaml` rule
`secrets/.*\.yaml$` covers it):

```bash
cd ~/projects/personal/dotfiles/nix
sops secrets/twilio.yaml
# TWILIO_ACCOUNT_SID: AC...
# TWILIO_API_KEY: SK...
# TWILIO_API_SECRET: ...
```

Then wire the flake and the wrapper:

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

# API wrapper — injects secrets from SOPS, then calls the Rust CLI.
# The agent calls `api-wrapper <profile> <METHOD> <path>`;
# secrets are never visible to it.
(writeScript "api-wrapper" {
  checkPhase = "skip";
  text = ''
    ${pkgs.sops}/bin/sops decrypt --output-type json \
      "${config.home.homeDirectory}/projects/personal/dotfiles/nix/secrets/twilio.yaml" \
      | ${apiWrapperPkg}/bin/api-wrapper "$@"
  '';
})
```

Usage then carries no sops prefix at all:

```bash
api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Balance.json'
```

The wrapper is deliberately fixed to one sops group. If you add other
providers, add another `writeScript` pointing at that group — do not let the
agent pick the group via an environment variable, or it can point the wrapper
at `ai.yaml` and exfiltrate unrelated secrets in a request body.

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
